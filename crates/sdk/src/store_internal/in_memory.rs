#[allow(unused_imports)]
use bm_core::compact_runtime::CompactBTreeExt;
#[allow(unused_imports)]
use bm_core::compact_runtime::CompactSortExt;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Mutex, MutexGuard};

use bm_core::{Error, Result};
use serde_json::Value;

mod atomic_turn_batch;
#[cfg(all(test, feature = "nonproduction-replay-harness"))]
mod memory_budget_tests;
mod memory_usage;
mod scoped_projection;
#[cfg(feature = "nonproduction-replay-harness")]
use crate::enforce_event_key_budget;
#[cfg(feature = "nonproduction-replay-harness")]
use crate::store_budget_error;
use crate::store_internal::snapshot::StoreSnapshotBlob;
#[cfg(feature = "nonproduction-replay-harness")]
use crate::store_internal::transaction::{
    read_consistent_from_state, validate_restore_post_image_blob_bytes,
};
use crate::{
    enforce_logical_key_budget, materialize_metric_event_source,
    store_internal::transaction::{
        apply_transaction, read_bounded_known_keys_from_parts, read_scoped_projection_from_parts,
        validate_immutable_read_session_capacity, validate_scoped_projection_post_image,
        BackendTransactionState, StoreAdmissionAuthority, StoreBackendUsage,
        StoreBoundedKnownBlobRead, StoreBoundedKnownJsonRead, StoreBoundedKnownKeyReadResult,
        StoreImmutableReadSession, StoreReadReceipt, StoreReadSessionState,
        StoreTransactionAdmission, StoreTransactionContext,
    },
    MemoryStoreEvent, StoreCapacityBudget, StoreEngine, StoreEventLog, StoreMetricEventSourceRead,
    StoreTransactionReport, StoreTransactionRequest,
};
#[cfg(feature = "nonproduction-replay-harness")]
use crate::{
    StoreConsistentReadRequest, StoreConsistentReadResult, StoreSnapshotJsonDoc,
    StoreSnapshotReplaceReport,
};
pub(super) use memory_usage::MemoryWriteSample;
use memory_usage::{blob_row, event_row, json_row, MemoryAdmission, MemoryLedger};

pub struct InMemoryStoreEngine {
    capacity: StoreCapacityBudget,
    admission_authority: StoreAdmissionAuthority,
    state: Mutex<InMemoryStoreEngineState>,
}

#[derive(Default)]
struct InMemoryStoreEngineState {
    poisoned: bool,
    ledger: MemoryLedger,
    turn_undo: Option<Box<atomic_turn_batch::TurnUndo>>,
    json: BTreeMap<(String, String), Value>,
    blobs: BTreeMap<(String, String), Vec<u8>>,
    events: Vec<MemoryStoreEvent>,
    event_ids: BTreeSet<String>,
}

struct InMemoryImmutableReadSession<'a> {
    state: MutexGuard<'a, InMemoryStoreEngineState>,
    read: StoreReadSessionState,
}

impl InMemoryStoreEngineState {
    fn catalog_window(
        &self,
        selection: &super::transcript_query::CatalogSelection<'_>,
        after: Option<(u64, &str, &str)>,
        limit: usize,
    ) -> Result<Vec<bm_core::memory::ConversationCatalogHead>> {
        let ns = super::transcript_query::TRANSCRIPT_CATALOG_HEAD_NAMESPACE;
        let rows = self
            .json
            .range((ns.to_owned(), String::new())..)
            .take_while(|((namespace, _), _)| namespace == ns)
            .map(|((_, key), value)| {
                serde_json::from_value(value.clone())
                    .map(|head| (key.clone(), head))
                    .map_err(|err| Error::config("store_catalog_read_session", err.to_string()))
            });
        selection.select(rows, after, limit)
    }
}

impl StoreImmutableReadSession for InMemoryImmutableReadSession<'_> {
    fn json_keys_with_prefix(
        &mut self,
        namespace: &str,
        prefix: &str,
        after: &str,
        limit: usize,
    ) -> Result<Vec<String>> {
        Ok(super::transaction::json_prefix_keys(
            &self.state.json,
            namespace,
            prefix,
            after,
            limit,
        ))
    }
    fn recent_catalog_heads(
        &mut self,
        space: &str,
        subject: &str,
        channel: &str,
        limit: usize,
    ) -> Result<Vec<bm_core::memory::ConversationCatalogHead>> {
        self.state.catalog_window(
            &super::transcript_query::CatalogSelection::recent(space, subject, channel),
            None,
            limit,
        )
    }
    fn read_json_known_keys(
        &mut self,
        addresses: &[(String, String)],
    ) -> Result<Vec<StoreBoundedKnownJsonRead>> {
        addresses
            .iter()
            .map(|(namespace, key)| {
                self.read.record_json(
                    namespace,
                    key,
                    self.state
                        .json
                        .get(&(namespace.clone(), key.clone()))
                        .cloned(),
                )
            })
            .collect()
    }

    fn read_blob_known_keys(
        &mut self,
        addresses: &[(String, String)],
    ) -> Result<Vec<StoreBoundedKnownBlobRead>> {
        addresses
            .iter()
            .map(|(namespace, key)| {
                self.read.record_blob(
                    namespace,
                    key,
                    self.state
                        .blobs
                        .get(&(namespace.clone(), key.clone()))
                        .cloned(),
                )
            })
            .collect()
    }

    fn receipt(&self) -> Result<StoreReadReceipt> {
        self.read.receipt()
    }

    fn begin_catalog_scan(&mut self) -> Result<()> {
        self.read.begin_catalog_scan()
    }

    fn checkpoint_catalog_batch(&mut self) -> Result<StoreReadReceipt> {
        self.read.checkpoint_catalog_batch()
    }
}

impl InMemoryStoreEngine {
    fn lock_state(&self, stage: &'static str) -> Result<MutexGuard<'_, InMemoryStoreEngineState>> {
        let state = crate::store_internal::error::lock_mutex(
            &self.state,
            stage,
            "in_memory_store_lock_poisoned",
        )?;
        if state.poisoned {
            return Err(Error::config_code(stage, "in_memory_store_state_poisoned"));
        }
        Ok(state)
    }

    pub fn new(capacity: StoreCapacityBudget) -> Self {
        Self::new_with_admission_authority(capacity, StoreAdmissionAuthority::new())
    }

    pub(crate) fn new_with_admission_authority(
        capacity: StoreCapacityBudget,
        admission_authority: StoreAdmissionAuthority,
    ) -> Self {
        Self {
            capacity,
            admission_authority,
            state: Mutex::new(InMemoryStoreEngineState::default()),
        }
    }
}

impl Default for InMemoryStoreEngine {
    fn default() -> Self {
        Self::new(StoreCapacityBudget::full())
    }
}

fn apply_in_memory_transaction_plan(
    state: &mut InMemoryStoreEngineState,
    mutations: Vec<crate::StoreEngineMutation>,
) -> Result<()> {
    for mutation in mutations {
        match mutation {
            crate::StoreEngineMutation::PutJson {
                namespace,
                key,
                value,
            } => {
                state.put_json((namespace, key), value);
            }
            crate::StoreEngineMutation::DeleteJson { namespace, key } => {
                state.delete_json(&(namespace, key));
            }
            crate::StoreEngineMutation::PutBlob {
                namespace,
                key,
                value,
            } => {
                state.put_blob_record((namespace, key), value);
            }
            crate::StoreEngineMutation::DeleteBlob { namespace, key } => {
                state.delete_blob_record(&(namespace, key));
            }
            crate::StoreEngineMutation::AppendEvent { event } => {
                state.push_event(*event);
            }
            crate::StoreEngineMutation::DeleteJsonIfPresent { .. }
            | crate::StoreEngineMutation::DeleteBlobIfPresent { .. } => {
                return Err(Error::config(
                    "memory_write_transaction",
                    "conditional mutation reached in-memory primitive execution",
                ));
            }
        }
    }
    Ok(())
}

impl StoreEventLog for InMemoryStoreEngine {
    #[cfg(feature = "nonproduction-replay-harness")]
    fn append_event(&self, event: MemoryStoreEvent) -> Result<()> {
        enforce_event_key_budget(self.capacity, &event, "in_memory_store_event")?;
        let mut state = self.lock_state("in_memory_store_event")?;
        state.require_outside_turn_batch()?;
        if state.event_ids.contains(&event.event_id) {
            return Err(Error::config(
                "store_event_log",
                format!("duplicate event id {}", event.event_id),
            ));
        }
        if state.events.len() >= self.capacity.event_log_max_items {
            return Err(store_budget_error(format!(
                "event log items {} exceed {}",
                state.events.len().saturating_add(1),
                self.capacity.event_log_max_items
            )));
        }
        let old_event_capacity = state.events.capacity();
        state.push_event(event);
        state.note_commit(old_event_capacity);
        Ok(())
    }

    #[cfg(any(test, feature = "nonproduction-replay-harness"))]
    fn read_events(&self) -> Result<Vec<MemoryStoreEvent>> {
        Ok(self.lock_state("in_memory_store_event")?.events.clone())
    }
}

impl StoreEngine for InMemoryStoreEngine {
    fn with_atomic_write(
        &self,
        run: &mut dyn FnMut(std::sync::Arc<dyn StoreEngine>) -> Result<()>,
    ) -> Result<()> {
        self.run_turn_batch(run)
    }

    fn admission_authority(&self) -> &StoreAdmissionAuthority {
        &self.admission_authority
    }

    fn read_metric_events(
        &self,
        capacity: StoreCapacityBudget,
    ) -> Result<StoreMetricEventSourceRead> {
        let state = self.lock_state("in_memory_store_metric_events")?;
        materialize_metric_event_source(&state.events, capacity)
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    fn store_capacity(&self) -> StoreCapacityBudget {
        self.capacity
    }

    fn commit_transaction_admitted(
        &self,
        request: &StoreTransactionRequest,
        admission: &StoreTransactionAdmission,
    ) -> Result<StoreTransactionReport> {
        let mut state = self.lock_state("memory_write_transaction")?;
        admission.validate_inside_engine_fence(self.capacity, &self.admission_authority)?;
        let mut memory = MemoryAdmission::begin(&state, admission.memory_sample)?;
        if let Some(undo) = &state.turn_undo {
            memory.charge(undo.bytes)?;
        }
        memory.charge_request(request)?;
        super::platform::subject_authority::validate_live_authority(admission, |ns, key| {
            let current = state.json.get(&(ns.into(), key.into()));
            if let Some(root) = current {
                // Both comparison values are released before staging the content read set.
                memory.check_scratch(json_row(ns, key, root).saturating_mul(2))?;
            }
            Ok(current.cloned())
        })?;
        let mut touched = BackendTransactionState::default();
        for address in &request.read_set().json {
            if let Some(value) = state.json.get(address) {
                memory.charge_read(json_row(&address.0, &address.1, value))?;
                touched.json.insert(address.clone(), value.clone());
            }
        }
        for address in &request.read_set().blobs {
            if let Some(value) = state.blobs.get(address) {
                memory.charge_read(blob_row(&address.0, &address.1, value.capacity()))?;
                touched.blobs.insert(address.clone(), value.clone());
            }
        }
        for (namespace, prefix) in &request.read_set().json_prefixes {
            for (address, value) in state.json.range((namespace.clone(), prefix.clone())..) {
                if address.0 != *namespace || !address.1.starts_with(prefix) {
                    break;
                }
                if !touched.json.contains_key(address) {
                    memory.charge_read(json_row(&address.0, &address.1, value))?;
                    touched.json.insert(address.clone(), value.clone());
                }
            }
        }
        super::transaction::expand_owner_transaction_dependencies(
            request,
            admission.operation_capacity(),
            &mut touched,
            |ns, prefix, after, count| {
                Ok(super::transaction::json_prefix_keys(
                    &state.json,
                    ns,
                    prefix,
                    after,
                    count,
                ))
            },
            |namespace, key, _remaining| {
                let value = state.json.get(&(namespace.to_owned(), key.to_owned()));
                if let Some(value) = value {
                    memory.charge_read(json_row(namespace, key, value))?;
                }
                Ok(value.cloned())
            },
        )?;
        let existing_event_ids = request
            .mutations
            .iter()
            .filter_map(crate::store_internal::transaction::mutation_event_id)
            .filter(|event_id| state.event_ids.contains(*event_id))
            .map(str::to_string)
            .collect();
        let usage = if request.initializes_authority_directory()
            || memory_usage::count_whole_store(admission.memory_sample)
        {
            StoreBackendUsage {
                kv_entries: state.json.len().saturating_add(state.blobs.len()),
                blob_bytes: state.ledger.blob_bytes,
                event_count: state.events.len(),
            }
        } else {
            StoreBackendUsage::touched(&touched)
        };
        if request.initializes_authority_directory() {
            for event in &state.events {
                super::platform::subject_authority::require_bootstrap_event(event)?;
            }
        }
        let mut plan = apply_transaction(
            admission,
            request,
            &StoreTransactionContext {
                touched,
                usage,
                existing_event_ids,
            },
        )?;
        let final_events = state
            .events
            .len()
            .saturating_add(plan.report.appended_events);
        let mut inserted_json = 0;
        let mut inserted_blobs = 0;
        for mutation in &plan.effective_mutations {
            match mutation {
                crate::StoreEngineMutation::PutJson { namespace, key, .. } => {
                    inserted_json +=
                        usize::from(!state.json.contains_key(&(namespace.clone(), key.clone())));
                }
                crate::StoreEngineMutation::PutBlob { namespace, key, .. } => {
                    inserted_blobs +=
                        usize::from(!state.blobs.contains_key(&(namespace.clone(), key.clone())));
                }
                _ => {}
            }
        }
        memory.charge_index_splits(
            &state,
            inserted_json,
            inserted_blobs,
            plan.report.appended_events,
        )?;
        if let Some(undo) = &state.turn_undo {
            undo.admit_changes(&state, &plan.effective_mutations, &mut memory, admission)?;
        }
        memory.reserve_events(&mut state, final_events)?;
        apply_in_memory_transaction_plan(&mut state, plan.effective_mutations)?;
        plan.report.budget_report.in_memory = memory.finish(&mut state);
        Ok(plan.report)
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    fn read_consistent(
        &self,
        request: &StoreConsistentReadRequest,
    ) -> Result<StoreConsistentReadResult> {
        let state = self.lock_state("in_memory_store_read_consistent")?;
        Ok(read_consistent_from_state(
            request,
            &BackendTransactionState {
                json: state.json.clone(),
                blobs: state.blobs.clone(),
                events: state.events.clone(),
            },
        ))
    }

    fn read_consistent_known_keys(
        &self,
        json_keys: &[(String, String)],
        blob_keys: &[(String, String)],
        include_events: bool,
        capacity: StoreCapacityBudget,
    ) -> Result<StoreBoundedKnownKeyReadResult> {
        let state = self.lock_state("in_memory_store_read_known_keys")?;
        read_bounded_known_keys_from_parts(
            json_keys,
            blob_keys,
            include_events,
            capacity,
            &state.json,
            &state.blobs,
            &state.events,
        )
    }

    fn open_immutable_read_session<'a>(
        &'a self,
        capacity: StoreCapacityBudget,
    ) -> Result<Box<dyn StoreImmutableReadSession + 'a>> {
        validate_immutable_read_session_capacity(self.capacity, capacity)?;
        Ok(Box::new(InMemoryImmutableReadSession {
            state: self.lock_state("in_memory_read_session")?,
            read: StoreReadSessionState::new(capacity),
        }))
    }

    fn read_scoped_projection(
        &self,
        request: &crate::StoreScopedProjectionRequest,
        capacity: StoreCapacityBudget,
    ) -> Result<crate::StoreScopedProjection> {
        let state = self.lock_state("store_scoped_projection")?;
        read_scoped_projection_from_parts(request, capacity, &state.json, &state.events)
    }

    fn read_scoped_projection_with_visual_media(
        &self,
        request: &crate::StoreScopedProjectionRequest,
        capacity: StoreCapacityBudget,
    ) -> Result<super::engine::StoreScopedVisualMediaProjection> {
        self.read_scoped_projection_with_transcript_blobs(request, capacity, true)
    }

    fn read_scoped_projection_with_transcript_blobs(
        &self,
        request: &crate::StoreScopedProjectionRequest,
        capacity: StoreCapacityBudget,
        include_visual_media: bool,
    ) -> Result<super::engine::StoreScopedVisualMediaProjection> {
        let state = self.lock_state("store_scoped_projection")?;
        let projection =
            read_scoped_projection_from_parts(request, capacity, &state.json, &state.events)?;
        let tx_blobs = super::unified_transcript::collect_settled_v32_transcript_blobs_under_fence(
            &projection.json_docs,
            capacity,
            |key, _remaining| {
                Ok(state
                    .blobs
                    .get(&(
                        super::unified_transcript::CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE.into(),
                        key.into(),
                    ))
                    .cloned())
            },
        )?;
        let mut selected = if include_visual_media {
            super::engine::collect_scoped_visual_media_under_fence(
                projection,
                capacity,
                |key, _remaining| {
                    Ok(state
                        .blobs
                        .get(&(
                            super::perception::PERCEPTION_MEDIA_NAMESPACE.into(),
                            key.into(),
                        ))
                        .cloned())
                },
            )?
        } else {
            super::engine::StoreScopedVisualMediaProjection {
                projection,
                blobs: Vec::new(),
            }
        };
        selected.blobs.extend(tx_blobs);
        Ok(selected)
    }

    fn replace_scoped_projection(
        &self,
        request: &crate::StoreScopedProjectionReplaceRequest,
        admission: &StoreTransactionAdmission,
    ) -> Result<crate::StoreScopedProjectionReplaceReport> {
        self.replace_scoped_projection_internal(request, None, admission)
    }

    fn replace_scoped_projection_with_visual_media(
        &self,
        request: &crate::StoreScopedProjectionReplaceRequest,
        media_blobs: &[StoreSnapshotBlob],
        admission: &StoreTransactionAdmission,
    ) -> Result<crate::StoreScopedProjectionReplaceReport> {
        self.replace_scoped_projection_internal(request, Some(media_blobs), admission)
    }

    fn get_json_value(&self, namespace: &str, key: &str) -> Result<Option<Value>> {
        enforce_logical_key_budget(self.capacity, namespace, key, "in_memory_json_read")?;
        Ok(self
            .lock_state("in_memory_json_read")?
            .json
            .get(&(namespace.to_string(), key.to_string()))
            .cloned())
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    fn put_json_value(&self, namespace: &str, key: &str, value: Value) -> Result<()> {
        enforce_logical_key_budget(self.capacity, namespace, key, "in_memory_json_write")?;
        let mut state = self.lock_state("in_memory_json_write")?;
        state.require_outside_turn_batch()?;
        let storage_key = (namespace.to_string(), key.to_string());
        if !state.json.contains_key(&storage_key)
            && state.json.len() >= self.capacity.kv_max_entries
        {
            return Err(store_budget_error(format!(
                "kv entries {} exceed {}",
                state.json.len().saturating_add(1),
                self.capacity.kv_max_entries
            )));
        }
        let old_event_capacity = state.events.capacity();
        state.put_json(storage_key, value);
        state.note_commit(old_event_capacity);
        Ok(())
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    fn delete_json_value(&self, namespace: &str, key: &str) -> Result<bool> {
        enforce_logical_key_budget(self.capacity, namespace, key, "in_memory_json_delete")?;
        let mut state = self.lock_state("in_memory_json_delete")?;
        state.require_outside_turn_batch()?;
        let old_event_capacity = state.events.capacity();
        let removed = state.delete_json(&(namespace.into(), key.into()));
        state.note_commit(old_event_capacity);
        Ok(removed)
    }

    fn message_index_window(
        &self,
        query: &super::message_index::MessageSelection<'_>,
        after: Option<&super::message_index::MessageIndexPosition>,
        limit: usize,
    ) -> Result<Vec<(String, super::message_index::MessageIndexCandidate)>> {
        use super::message_index::{NAMESPACE, STAGE};
        use std::ops::Bound::{Excluded, Unbounded};
        let state = self.lock_state(STAGE)?;
        let start = (NAMESPACE.to_owned(), query.first_key(after).to_owned());
        let rows = state
            .json
            .range((Excluded(start), Unbounded))
            .take_while(|((namespace, _), _)| namespace == NAMESPACE)
            .map(|((_, key), value)| {
                let row = serde_json::from_value(value.clone())
                    .map_err(|error| Error::config(STAGE, error.to_string()))?;
                Ok((key.clone(), row))
            });
        query.portable_window(after, limit, rows)
    }

    fn catalog_window(
        &self,
        selection: &super::transcript_query::CatalogSelection<'_>,
        after: Option<(u64, &str, &str)>,
        limit: usize,
    ) -> Result<Vec<bm_core::memory::ConversationCatalogHead>> {
        self.lock_state("store_catalog_read_session")?
            .catalog_window(selection, after, limit)
    }

    fn list_json_keys(&self, namespace: &str) -> Result<Vec<String>> {
        enforce_logical_key_budget(self.capacity, namespace, "", "in_memory_json_list")?;
        let mut keys = self
            .lock_state("in_memory_json_list")?
            .json
            .keys()
            .filter(|(candidate_namespace, _key)| candidate_namespace == namespace)
            .map(|(_candidate_namespace, key)| key.clone())
            .collect::<Vec<_>>();
        keys.compact_sort();
        Ok(keys)
    }

    fn list_json_keys_by_prefix_window(
        &self,
        namespace: &str,
        prefix: &str,
        after_key: Option<&str>,
        limit: usize,
    ) -> Result<Vec<String>> {
        enforce_logical_key_budget(self.capacity, namespace, prefix, "in_memory_json_list")?;
        if limit == 0 {
            return Ok(Vec::new());
        }
        use std::ops::Bound;
        let state = self.lock_state("in_memory_json_list")?;
        let ns = namespace.to_string();
        let lower = match after_key {
            Some(after) if after >= prefix => Bound::Excluded((ns.clone(), after.to_string())),
            _ => Bound::Included((ns.clone(), prefix.to_string())),
        };
        let upper = match super::engine::prefix_exclusive_upper_bound(prefix) {
            Some(bound) => Bound::Excluded((ns.clone(), bound)),
            None => Bound::Unbounded,
        };
        let mut out = Vec::new();
        for ((entry_ns, key), _) in state.json.range((lower, upper)) {
            if entry_ns != namespace || !key.starts_with(prefix) {
                break;
            }
            out.push(key.clone());
            if out.len() >= limit {
                break;
            }
        }
        Ok(out)
    }

    fn get_blob(&self, namespace: &str, key: &str) -> Result<Option<Vec<u8>>> {
        enforce_logical_key_budget(self.capacity, namespace, key, "in_memory_blob_read")?;
        Ok(self
            .lock_state("in_memory_blob_read")?
            .blobs
            .get(&(namespace.to_string(), key.to_string()))
            .cloned())
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    fn put_blob(&self, namespace: &str, key: &str, value: &[u8]) -> Result<()> {
        enforce_logical_key_budget(self.capacity, namespace, key, "in_memory_blob_write")?;
        let mut state = self.lock_state("in_memory_blob_write")?;
        state.require_outside_turn_batch()?;
        let storage_key = (namespace.to_string(), key.to_string());
        let current_bytes = state.ledger.blob_bytes;
        let previous = state.blobs.get(&storage_key).map(Vec::len).unwrap_or(0);
        let next_bytes = current_bytes
            .saturating_sub(previous)
            .saturating_add(value.len());
        if next_bytes > self.capacity.blob_max_bytes {
            return Err(store_budget_error(format!(
                "blob bytes {} exceed {}",
                next_bytes, self.capacity.blob_max_bytes
            )));
        }
        let old_event_capacity = state.events.capacity();
        state.put_blob_record(storage_key, value.to_vec());
        state.note_commit(old_event_capacity);
        Ok(())
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    fn delete_blob(&self, namespace: &str, key: &str) -> Result<bool> {
        enforce_logical_key_budget(self.capacity, namespace, key, "in_memory_blob_delete")?;
        let mut state = self.lock_state("in_memory_blob_delete")?;
        state.require_outside_turn_batch()?;
        let old_event_capacity = state.events.capacity();
        let removed = state.delete_blob_record(&(namespace.into(), key.into()));
        state.note_commit(old_event_capacity);
        Ok(removed)
    }

    fn list_blob_keys(&self, namespace: &str) -> Result<Vec<String>> {
        enforce_logical_key_budget(self.capacity, namespace, "", "in_memory_blob_list")?;
        let mut keys = self
            .lock_state("in_memory_blob_list")?
            .blobs
            .keys()
            .filter(|(candidate_namespace, _key)| candidate_namespace == namespace)
            .map(|(_candidate_namespace, key)| key.clone())
            .collect::<Vec<_>>();
        keys.compact_sort();
        Ok(keys)
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    fn replace_snapshot(
        &self,
        json_namespaces: &[&str],
        blob_namespaces: &[&str],
        json_docs: &[StoreSnapshotJsonDoc],
        blobs: &[StoreSnapshotBlob],
        events: &[MemoryStoreEvent],
    ) -> Result<StoreSnapshotReplaceReport> {
        super::platform::subject_authority::reject_replacement(
            json_namespaces.iter().copied(),
            json_docs,
        )?;
        if events.len() > self.capacity.event_log_max_items {
            return Err(store_budget_error(format!(
                "event log items {} exceed {}",
                events.len(),
                self.capacity.event_log_max_items
            )));
        }
        let mut event_ids = BTreeSet::new();
        for event in events {
            enforce_event_key_budget(self.capacity, event, "in_memory_snapshot_import")?;
            if !event_ids.insert(event.event_id.clone()) {
                return Err(Error::config(
                    "store_event_log",
                    format!("duplicate event id {}", event.event_id),
                ));
            }
        }

        let json_namespace_set = namespace_set(json_namespaces);
        let blob_namespace_set = namespace_set(blob_namespaces);
        let json_snapshot_keys = json_docs
            .iter()
            .map(|doc| {
                enforce_logical_key_budget(
                    self.capacity,
                    &doc.namespace,
                    &doc.key,
                    "in_memory_snapshot_import",
                )?;
                Ok((doc.namespace.clone(), doc.key.clone()))
            })
            .try_collect_btree_set()?;
        let blob_snapshot_keys = blobs
            .iter()
            .map(|blob| {
                enforce_logical_key_budget(
                    self.capacity,
                    &blob.namespace,
                    &blob.key,
                    "in_memory_snapshot_import",
                )?;
                Ok((blob.namespace.clone(), blob.key.clone()))
            })
            .try_collect_btree_set()?;

        let mut state = self.lock_state("in_memory_snapshot_import")?;
        state.require_outside_turn_batch()?;
        let retained_json_entries = state
            .json
            .keys()
            .filter(|(namespace, _key)| !json_namespace_set.contains(namespace.as_str()))
            .count();
        let final_json_entries = retained_json_entries.saturating_add(json_docs.len());
        if final_json_entries > self.capacity.kv_max_entries {
            return Err(store_budget_error(format!(
                "kv entries {} exceed {}",
                final_json_entries, self.capacity.kv_max_entries
            )));
        }
        validate_restore_post_image_blob_bytes(
            self.capacity,
            state
                .blobs
                .iter()
                .filter(|((namespace, _key), _value)| {
                    !blob_namespace_set.contains(namespace.as_str())
                })
                .map(|(_key, value)| value.len()),
            blobs.iter().map(|blob| blob.value.len()),
        )?;
        let json_deleted = state
            .json
            .keys()
            .filter(|(namespace, key)| {
                json_namespace_set.contains(namespace.as_str())
                    && !json_snapshot_keys.contains(&(namespace.clone(), key.clone()))
            })
            .count();
        let blobs_deleted = state
            .blobs
            .keys()
            .filter(|(namespace, key)| {
                blob_namespace_set.contains(namespace.as_str())
                    && !blob_snapshot_keys.contains(&(namespace.clone(), key.clone()))
            })
            .count();

        let old_event_capacity = state.events.capacity();
        let InMemoryStoreEngineState {
            ledger,
            json,
            blobs: live_blobs,
            ..
        } = &mut *state;
        json.retain(|(namespace, key), value| {
            if json_namespace_set.contains(namespace.as_str()) {
                ledger.rows = ledger.rows.saturating_sub(json_row(namespace, key, value));
                return false;
            }
            true
        });
        live_blobs.retain(|(namespace, key), value| {
            if blob_namespace_set.contains(namespace.as_str()) {
                ledger.rows =
                    ledger
                        .rows
                        .saturating_sub(blob_row(namespace, key, value.capacity()));
                ledger.blob_bytes -= value.len();
                return false;
            }
            true
        });
        for doc in json_docs {
            state.put_json((doc.namespace.clone(), doc.key.clone()), doc.value.clone());
        }
        for blob in blobs {
            state.put_blob_record(
                (blob.namespace.clone(), blob.key.clone()),
                blob.value.clone(),
            );
        }
        let old_events = state.events.iter().map(event_row).sum();
        state.ledger.rows = state.ledger.rows.saturating_sub(old_events);
        state.events.clear();
        state.event_ids.clear();
        for event in events {
            state.push_event(event.clone());
        }
        state.note_commit(old_event_capacity);

        Ok(StoreSnapshotReplaceReport {
            json_deleted,
            blobs_deleted,
            events_imported: events.len(),
        })
    }
}

#[cfg(feature = "nonproduction-replay-harness")]
fn namespace_set(namespaces: &[&str]) -> BTreeSet<String> {
    namespaces
        .iter()
        .map(|namespace| (*namespace).to_string())
        .collect()
}

#[cfg(test)]
mod poisoned_lock_tests {
    use super::*;

    #[test]
    fn poisoned_in_memory_state_lock_fails_closed() {
        let engine = InMemoryStoreEngine::new(StoreCapacityBudget::full());
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = engine.state.lock().unwrap();
            panic!("intentional poison");
        }));
        let err = engine.get_json_value("world_sense", "k").unwrap_err();
        assert!(err.to_string().contains("in_memory_store_lock_poisoned"));
    }

    #[test]
    fn poisoned_flag_fails_closed_after_corrupted_batch() {
        let engine = InMemoryStoreEngine::new(StoreCapacityBudget::full());
        engine.state.lock().unwrap().poisoned = true;
        let err = engine.list_json_keys("world_sense").unwrap_err();
        assert!(err.to_string().contains("in_memory_store_state_poisoned"));
    }
}
