mod atomic_turn_batch;

#[allow(unused_imports)]
use bm_core::compact_runtime::CompactBTreeExt;
#[allow(unused_imports)]
use bm_core::compact_runtime::CompactSortExt;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard};

use bm_core::{Error, Result};
use serde_json::Value;

#[cfg(feature = "nonproduction-replay-harness")]
use crate::enforce_event_key_budget;
#[cfg(feature = "nonproduction-replay-harness")]
use crate::store_budget_error;
use crate::store_internal::embedded_flash::EmbeddedFlashStore;
use crate::store_internal::embedded_wal::{EmbeddedRedoRecord, EmbeddedRedoWal};
use crate::store_internal::platform::StoreOpenPreflight;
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
    MemoryStoreEvent, StoreBackendConfig, StoreCapacityBudget, StoreEngine, StoreEventLog,
    StoreMetricEventSourceRead, StoreRepairReport, StoreSchemaManifest, StoreTransactionReport,
    StoreTransactionRequest,
};
#[cfg(feature = "nonproduction-replay-harness")]
use crate::{
    StoreConsistentReadRequest, StoreConsistentReadResult, StoreSnapshotJsonDoc,
    StoreSnapshotReplaceReport,
};

pub struct EmbeddedStoreEngine {
    capacity: StoreCapacityBudget,
    admission_authority: StoreAdmissionAuthority,
    flash: Option<Arc<EmbeddedFlashStore>>,
    state: Mutex<EmbeddedStoreState>,
}

#[derive(Default)]
struct EmbeddedStoreState {
    poisoned: bool,
    batch: Option<Box<atomic_turn_batch::TurnBatch>>,
    closed_batch: bool,
    json: BTreeMap<(String, String), Box<[u8]>>,
    blob_lengths: BTreeMap<(String, String), usize>,
    volatile_blobs: BTreeMap<(String, String), Vec<u8>>,
    events: Vec<MemoryStoreEvent>,
    event_ids: BTreeSet<String>,
}

#[inline(never)]
fn encode_json_box(value: &Value, stage: &'static str) -> Result<Box<[u8]>> {
    bm_core::compact_runtime::json::value_to_vec(value)
        .map(Vec::into_boxed_slice)
        .map_err(|error| Error::config(stage, error.to_string()))
}

#[inline(never)]
fn decode_json_bytes(raw: &[u8], stage: &'static str) -> Result<Value> {
    bm_core::compact_runtime::json::value_from_slice(raw)
        .map_err(|error| Error::config(stage, error.to_string()))
}

fn get_decoded_json(
    state: &EmbeddedStoreState,
    namespace: &str,
    key: &str,
    stage: &'static str,
) -> Result<Option<Value>> {
    state
        .json
        .get(&(namespace.to_owned(), key.to_owned()))
        .map(|raw| decode_json_bytes(raw, stage))
        .transpose()
}

fn materialize_value_map(
    json: &BTreeMap<(String, String), Box<[u8]>>,
    stage: &'static str,
) -> Result<BTreeMap<(String, String), Value>> {
    let mut out = BTreeMap::new();
    for (addr, raw) in json {
        out.insert(addr.clone(), decode_json_bytes(raw, stage)?);
    }
    Ok(out)
}

fn read_blob_bytes(
    flash: Option<&EmbeddedFlashStore>,
    state: &EmbeddedStoreState,
    namespace: &str,
    key: &str,
    stage: &'static str,
) -> Result<Option<Vec<u8>>> {
    let address = (namespace.to_string(), key.to_string());
    if !state.blob_lengths.contains_key(&address) {
        return Ok(None);
    }
    if let Some(bytes) = state.volatile_blobs.get(&address) {
        return Ok(Some(bytes.clone()));
    }
    match flash.or_else(|| state.batch_flash()) {
        Some(flash) => flash.read_blob_entry(namespace, key, stage),
        None => Ok(None),
    }
}

struct EmbeddedImmutableReadSession<'a> {
    flash: Option<&'a EmbeddedFlashStore>,
    state: MutexGuard<'a, EmbeddedStoreState>,
    read: StoreReadSessionState,
}

impl EmbeddedStoreState {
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
                serde_json::from_slice(value)
                    .map(|head| (key.clone(), head))
                    .map_err(|err| Error::config("store_catalog_read_session", err.to_string()))
            });
        selection.select(rows, after, limit)
    }
}

impl StoreImmutableReadSession for EmbeddedImmutableReadSession<'_> {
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
                let decoded =
                    get_decoded_json(&self.state, namespace, key, "embedded_store_json_read")?;
                self.read.record_json(namespace, key, decoded)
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
                let bytes = read_blob_bytes(
                    self.flash,
                    &self.state,
                    namespace,
                    key,
                    "embedded_store_blob_read",
                )?;
                self.read.record_blob(namespace, key, bytes)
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

impl EmbeddedStoreEngine {
    fn lock_state(&self) -> Result<MutexGuard<'_, EmbeddedStoreState>> {
        let state = crate::store_internal::error::lock_mutex(
            &self.state,
            "embedded_store_lock",
            "embedded_store_lock_poisoned",
        )?;
        if state.poisoned {
            return Err(Error::config_code(
                "embedded_store_lock",
                "embedded_store_state_poisoned",
            ));
        }
        if let Some(flash) = &self.flash {
            flash.validate_mounted_generation()?;
        }
        if state.closed_batch {
            return Err(Error::config_code("atomic_turn_batch", "turn_batch_closed"));
        }
        Ok(state)
    }

    #[cfg(feature = "nonproduction-replay-harness")]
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
            flash: None,
            state: Mutex::new(EmbeddedStoreState::default()),
        }
    }

    pub(crate) fn open_with_capacity_and_authority(
        config: &StoreBackendConfig,
        capacity: StoreCapacityBudget,
        admission_authority: StoreAdmissionAuthority,
        open_preflight: Option<&StoreOpenPreflight>,
        now_secs: u64,
    ) -> Result<(Self, StoreRepairReport, StoreSchemaManifest)> {
        let (flash, loaded, repair, manifest) =
            EmbeddedFlashStore::open(config, capacity, open_preflight, now_secs)?;
        Ok((
            Self {
                capacity,
                admission_authority,
                flash: Some(Arc::new(flash)),
                state: Mutex::new(EmbeddedStoreState {
                    poisoned: false,
                    batch: None,
                    closed_batch: false,
                    json: loaded.json,
                    blob_lengths: loaded.blob_lengths,
                    volatile_blobs: BTreeMap::new(),
                    events: loaded.events,
                    event_ids: loaded.event_ids,
                }),
            },
            repair,
            manifest,
        ))
    }
}

fn build_redo_wal_for_mutations(
    transaction_id: &str,
    prefix_len: usize,
    max_event_items: usize,
    mutations: &[crate::StoreEngineMutation],
    pruned_events_prefix: Option<&[MemoryStoreEvent]>,
) -> Result<EmbeddedRedoWal> {
    let mut records = Vec::with_capacity(mutations.len() + 1);
    let mut appended_events = Vec::new();
    for mutation in mutations {
        match mutation {
            crate::StoreEngineMutation::PutJson {
                namespace,
                key,
                value,
            } => {
                let raw_json = bm_core::compact_runtime::json::value_to_vec(value)
                    .map_err(|e| Error::config("memory_write_transaction", e.to_string()))?;
                records.push(EmbeddedRedoRecord::PutJson {
                    namespace: namespace.clone(),
                    key: key.clone(),
                    raw_json,
                });
            }
            crate::StoreEngineMutation::DeleteJson { namespace, key } => {
                records.push(EmbeddedRedoRecord::DeleteJson {
                    namespace: namespace.clone(),
                    key: key.clone(),
                });
            }
            crate::StoreEngineMutation::PutBlob {
                namespace,
                key,
                value,
            } => {
                records.push(EmbeddedRedoRecord::PutBlob {
                    namespace: namespace.clone(),
                    key: key.clone(),
                    bytes: value.clone(),
                });
            }
            crate::StoreEngineMutation::DeleteBlob { namespace, key } => {
                records.push(EmbeddedRedoRecord::DeleteBlob {
                    namespace: namespace.clone(),
                    key: key.clone(),
                });
            }
            crate::StoreEngineMutation::AppendEvent { event } => {
                appended_events.push((**event).clone());
            }
            crate::StoreEngineMutation::DeleteJsonIfPresent { .. }
            | crate::StoreEngineMutation::DeleteBlobIfPresent { .. } => {
                return Err(Error::config_code(
                    "memory_write_transaction",
                    "conditional_mutation_reached_primitive_execution",
                ));
            }
        }
    }
    if let Some(pruned_prefix) = pruned_events_prefix {
        let mut next_events = pruned_prefix.to_vec();
        next_events.extend(appended_events);
        records.push(EmbeddedRedoRecord::ReplaceEvents {
            events: next_events,
        });
    } else if !appended_events.is_empty() {
        records.push(EmbeddedRedoRecord::AppendEvents {
            prefix_len,
            max_items: max_event_items,
            events: appended_events,
        });
    }
    Ok(EmbeddedRedoWal {
        transaction_id: transaction_id.to_string(),
        records,
    })
}

fn apply_embedded_transaction_plan(
    state: &mut EmbeddedStoreState,
    is_persistent: bool,
    mutations: &[crate::StoreEngineMutation],
) -> Result<()> {
    for mutation in mutations {
        match mutation {
            crate::StoreEngineMutation::PutJson {
                namespace,
                key,
                value,
            } => {
                let boxed = encode_json_box(value, "memory_write_transaction")?;
                state.json.insert((namespace.clone(), key.clone()), boxed);
            }
            crate::StoreEngineMutation::DeleteJson { namespace, key } => {
                state.json.remove(&(namespace.clone(), key.clone()));
            }
            crate::StoreEngineMutation::PutBlob {
                namespace,
                key,
                value,
            } => {
                let address = (namespace.clone(), key.clone());
                state.blob_lengths.insert(address.clone(), value.len());
                if !is_persistent {
                    state.volatile_blobs.insert(address, value.clone());
                }
            }
            crate::StoreEngineMutation::DeleteBlob { namespace, key } => {
                let address = (namespace.clone(), key.clone());
                state.blob_lengths.remove(&address);
                state.volatile_blobs.remove(&address);
            }
            crate::StoreEngineMutation::AppendEvent { event } => {
                state.event_ids.insert(event.event_id.clone());
                state.events.push((**event).clone());
            }
            crate::StoreEngineMutation::DeleteJsonIfPresent { .. }
            | crate::StoreEngineMutation::DeleteBlobIfPresent { .. } => {
                return Err(Error::config_code(
                    "memory_write_transaction",
                    "conditional_mutation_reached_primitive_execution",
                ));
            }
        }
    }
    Ok(())
}

impl EmbeddedStoreEngine {
    fn commit_inside_fence(
        &self,
        state: &mut EmbeddedStoreState,
        request: &StoreTransactionRequest,
        admission: &StoreTransactionAdmission,
    ) -> Result<StoreTransactionReport> {
        admission.validate_inside_engine_fence(self.capacity, &self.admission_authority)?;
        super::platform::subject_authority::validate_live_authority(admission, |ns, key| {
            get_decoded_json(state, ns, key, "memory_write_transaction")
        })?;
        let touched_blobs = request
            .read_set()
            .blobs
            .iter()
            .filter_map(|address| {
                read_blob_bytes(
                    self.flash.as_deref(),
                    state,
                    &address.0,
                    &address.1,
                    "memory_write_transaction",
                )
                .transpose()
                .map(|res| res.map(|value| (address.clone(), value)))
            })
            .try_collect_btree_map()?;
        let mut touched_json = BTreeMap::new();
        for address in &request.read_set().json {
            if let Some(raw) = state.json.get(address) {
                touched_json.insert(
                    address.clone(),
                    decode_json_bytes(raw, "memory_write_transaction")?,
                );
            }
        }
        for (namespace, prefix) in &request.read_set().json_prefixes {
            for (address, raw) in state.json.range((namespace.clone(), prefix.clone())..) {
                if address.0 != *namespace || !address.1.starts_with(prefix) {
                    break;
                }
                if !touched_json.contains_key(address) {
                    touched_json.insert(
                        address.clone(),
                        decode_json_bytes(raw, "memory_write_transaction")?,
                    );
                }
            }
        }
        let mut touched = BackendTransactionState {
            json: touched_json,
            blobs: touched_blobs,
            events: Vec::new(),
        };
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
                get_decoded_json(state, namespace, key, "memory_write_transaction")
            },
        )?;
        if let Some(batch) = &state.batch {
            if batch.admission.is_none() && !request.mutations.is_empty() {
                if let Some(flash) = state.batch_flash() {
                    flash.reserve_batch_frame(
                        (&state.json, &state.events),
                        admission.operation_capacity().snapshot_max_bytes,
                    )?;
                }
                state.batch.as_mut().expect("batch in progress").admission =
                    Some(admission.clone());
            }
        }
        let appended_lifecycle_only = request.mutations.iter().all(|m| match m {
            crate::StoreEngineMutation::AppendEvent { event } => {
                event.kind == crate::MemoryStoreEventKind::RuntimeLifecycle
            }
            _ => true,
        }) && request.mutations.iter().any(|m| {
            matches!(
                m,
                crate::StoreEngineMutation::AppendEvent { event }
                    if event.kind == crate::MemoryStoreEventKind::RuntimeLifecycle
            )
        });
        let mut pruned_lifecycle_events: Option<(
            Vec<MemoryStoreEvent>,
            BTreeSet<String>,
            Vec<(usize, MemoryStoreEvent)>,
        )> = None;
        if appended_lifecycle_only && state.events.len() >= self.capacity.event_log_max_items {
            let mut next_events = state.events.clone();
            let mut next_event_ids = state.event_ids.clone();
            let mut removed_events = Vec::new();
            while next_events.len() >= self.capacity.event_log_max_items {
                if let Some(pos) = next_events
                    .iter()
                    .position(|ev| ev.kind == crate::MemoryStoreEventKind::RuntimeLifecycle)
                {
                    let removed = next_events.remove(pos);
                    next_event_ids.remove(&removed.event_id);
                    removed_events.push((pos, removed));
                } else {
                    break;
                }
            }
            if !removed_events.is_empty() {
                pruned_lifecycle_events = Some((next_events, next_event_ids, removed_events));
            }
        }
        let effective_events = pruned_lifecycle_events
            .as_ref()
            .map_or(&state.events, |(ev, _, _)| ev);
        let effective_event_ids = pruned_lifecycle_events
            .as_ref()
            .map_or(&state.event_ids, |(_, ids, _)| ids);
        let existing_event_ids = request
            .mutations
            .iter()
            .filter_map(crate::store_internal::transaction::mutation_event_id)
            .filter(|event_id| effective_event_ids.contains(*event_id))
            .map(str::to_string)
            .collect();
        if request.initializes_authority_directory() {
            for event in effective_events {
                super::platform::subject_authority::require_bootstrap_event(event)?;
            }
        }
        let plan = apply_transaction(
            admission,
            request,
            &StoreTransactionContext {
                touched,
                usage: StoreBackendUsage {
                    kv_entries: state.json.len().saturating_add(state.blob_lengths.len()),
                    blob_bytes: state.blob_lengths.values().copied().sum(),
                    event_count: effective_events.len(),
                },
                existing_event_ids,
            },
        )?;
        if let Some(flash) = &self.flash {
            let wal = build_redo_wal_for_mutations(
                &request.transaction_id,
                effective_events.len(),
                self.capacity.event_log_max_items,
                &plan.effective_mutations,
                pruned_lifecycle_events
                    .as_ref()
                    .map(|(ev, _, _)| ev.as_slice()),
            )?;
            flash.commit_with_checkpoint(&wal, Some((&state.json, &state.events)))?;
        }
        atomic_turn_batch::TurnBatch::remember_changes(
            state,
            &plan.effective_mutations,
            admission.operation_capacity().snapshot_max_bytes,
        )?;
        if let Some((next_events, next_event_ids, removed_events)) = pruned_lifecycle_events {
            state.events = next_events;
            state.event_ids = next_event_ids;
            if let Some(batch) = &mut state.batch {
                for (pos, removed) in removed_events {
                    batch.record_removed_event(pos, removed);
                }
            }
        }
        apply_embedded_transaction_plan(state, self.flash.is_some(), &plan.effective_mutations)?;
        Ok(plan.report)
    }
}

impl StoreEventLog for EmbeddedStoreEngine {
    #[cfg(feature = "nonproduction-replay-harness")]
    fn append_event(&self, event: MemoryStoreEvent) -> Result<()> {
        enforce_event_key_budget(self.capacity, &event, "embedded_store_event")?;
        let mut state = self.lock_state()?;
        state.require_outside_turn_batch()?;
        if state.event_ids.contains(&event.event_id) {
            return Err(Error::config(
                "store_event_log",
                format!("duplicate event id {}", event.event_id),
            ));
        }
        let mut next_events = state.events.clone();
        let mut next_event_ids = state.event_ids.clone();
        next_event_ids.insert(event.event_id.clone());
        next_events.push(event);
        while next_events.len() > self.capacity.event_log_max_items {
            if let Some(removed_id) = next_events.first().map(|event| event.event_id.clone()) {
                next_event_ids.remove(&removed_id);
            }
            next_events.remove(0);
        }
        if let Some(flash) = &self.flash {
            flash.rewrite_events_durable(&next_events)?;
        }
        state.events = next_events;
        state.event_ids = next_event_ids;
        Ok(())
    }

    #[cfg(any(test, feature = "nonproduction-replay-harness"))]
    fn read_events(&self) -> Result<Vec<MemoryStoreEvent>> {
        Ok(self.lock_state()?.events.clone())
    }
}

impl StoreEngine for EmbeddedStoreEngine {
    fn with_atomic_write(
        &self,
        run: &mut dyn FnMut(Arc<dyn StoreEngine>) -> Result<()>,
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
        let state = self.lock_state()?;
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
        let mut state = self.lock_state()?;
        let result = self.commit_inside_fence(&mut state, request, admission);
        if result.is_err() {
            if let Some(batch) = &mut state.batch {
                batch.rejected = true;
            }
        }
        result
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    fn read_consistent(
        &self,
        request: &StoreConsistentReadRequest,
    ) -> Result<StoreConsistentReadResult> {
        let state = self.lock_state()?;
        let mut blobs = BTreeMap::new();
        for (namespace, key) in state.blob_lengths.keys() {
            if let Some(bytes) = read_blob_bytes(
                self.flash.as_deref(),
                &state,
                namespace,
                key,
                "embedded_store_consistent_read",
            )? {
                blobs.insert((namespace.clone(), key.clone()), bytes);
            }
        }
        let json_map = materialize_value_map(&state.json, "embedded_store_consistent_read")?;
        Ok(read_consistent_from_state(
            request,
            &BackendTransactionState {
                json: json_map,
                blobs,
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
        let state = self.lock_state()?;
        let mut requested_json = BTreeMap::new();
        for (namespace, key) in json_keys {
            if let Some(val) = get_decoded_json(&state, namespace, key, "embedded_store_json_read")?
            {
                requested_json.insert((namespace.clone(), key.clone()), val);
            }
        }
        let mut requested_blobs = BTreeMap::new();
        for (namespace, key) in blob_keys {
            if let Some(bytes) = read_blob_bytes(
                self.flash.as_deref(),
                &state,
                namespace,
                key,
                "embedded_store_blob_read",
            )? {
                requested_blobs.insert((namespace.clone(), key.clone()), bytes);
            }
        }
        read_bounded_known_keys_from_parts(
            json_keys,
            blob_keys,
            include_events,
            capacity,
            &requested_json,
            &requested_blobs,
            &state.events,
        )
    }

    fn open_immutable_read_session<'a>(
        &'a self,
        capacity: StoreCapacityBudget,
    ) -> Result<Box<dyn StoreImmutableReadSession + 'a>> {
        validate_immutable_read_session_capacity(self.capacity, capacity)?;
        Ok(Box::new(EmbeddedImmutableReadSession {
            flash: self.flash.as_deref(),
            state: self.lock_state()?,
            read: StoreReadSessionState::new(capacity),
        }))
    }

    fn read_scoped_projection(
        &self,
        request: &crate::StoreScopedProjectionRequest,
        capacity: StoreCapacityBudget,
    ) -> Result<crate::StoreScopedProjection> {
        let state = self.lock_state()?;
        let json_map = materialize_value_map(&state.json, "store_scoped_projection")?;
        read_scoped_projection_from_parts(request, capacity, &json_map, &state.events)
    }

    fn read_scoped_projection_with_visual_media(
        &self,
        request: &crate::StoreScopedProjectionRequest,
        capacity: StoreCapacityBudget,
    ) -> Result<super::engine::StoreScopedVisualMediaProjection> {
        self.read_scoped_projection_internal(request, capacity, true, false)
    }

    fn read_scoped_projection_with_transcript_blobs(
        &self,
        request: &crate::StoreScopedProjectionRequest,
        capacity: StoreCapacityBudget,
        include_visual_media: bool,
    ) -> Result<super::engine::StoreScopedVisualMediaProjection> {
        self.read_scoped_projection_internal(request, capacity, include_visual_media, true)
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
        enforce_logical_key_budget(self.capacity, namespace, key, "embedded_store_json_read")?;
        let state = self.lock_state()?;
        get_decoded_json(&state, namespace, key, "embedded_store_json_read")
    }

    fn read_json_for_decode(
        &self,
        _seal: crate::store_internal::engine::StoreDecodeSeal,
        namespace: &str,
        key: &str,
        on_bytes: &mut dyn FnMut(&[u8]) -> Result<()>,
        _on_value: &mut dyn FnMut(&Value) -> Result<()>,
    ) -> Result<bool> {
        enforce_logical_key_budget(self.capacity, namespace, key, "embedded_store_json_read")?;
        let raw = {
            let state = self.lock_state()?;
            state
                .json
                .get(&(namespace.to_owned(), key.to_owned()))
                .cloned()
        };
        match raw {
            Some(bytes) => {
                on_bytes(&bytes)?;
                Ok(true)
            }
            None => Ok(false),
        }
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    fn put_json_value(&self, namespace: &str, key: &str, value: Value) -> Result<()> {
        enforce_logical_key_budget(self.capacity, namespace, key, "embedded_store_json_write")?;
        let mut state = self.lock_state()?;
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
        let boxed = encode_json_box(&value, "embedded_store_json_write")?;
        if let Some(flash) = &self.flash {
            flash.write_json_direct(namespace, key, Some(&boxed))?;
        }
        state.json.insert(storage_key, boxed);
        Ok(())
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    fn delete_json_value(&self, namespace: &str, key: &str) -> Result<bool> {
        enforce_logical_key_budget(self.capacity, namespace, key, "embedded_store_json_delete")?;
        let mut state = self.lock_state()?;
        state.require_outside_turn_batch()?;
        let address = (namespace.to_string(), key.to_string());
        if !state.json.contains_key(&address) {
            return Ok(false);
        }
        if let Some(flash) = &self.flash {
            flash.write_json_direct(namespace, key, None)?;
        }
        state.json.remove(&address);
        Ok(true)
    }

    fn catalog_window(
        &self,
        selection: &super::transcript_query::CatalogSelection<'_>,
        after: Option<(u64, &str, &str)>,
        limit: usize,
    ) -> Result<Vec<bm_core::memory::ConversationCatalogHead>> {
        self.lock_state()?.catalog_window(selection, after, limit)
    }

    fn list_json_keys(&self, namespace: &str) -> Result<Vec<String>> {
        enforce_logical_key_budget(self.capacity, namespace, "", "embedded_store_json_list")?;
        let mut keys = self
            .lock_state()?
            .json
            .keys()
            .filter(|(candidate_namespace, _key)| candidate_namespace == namespace)
            .map(|(_candidate_namespace, key)| key.clone())
            .collect::<Vec<_>>();
        keys.compact_sort();
        Ok(keys)
    }

    fn get_blob(&self, namespace: &str, key: &str) -> Result<Option<Vec<u8>>> {
        enforce_logical_key_budget(self.capacity, namespace, key, "embedded_store_blob_read")?;
        let state = self.lock_state()?;
        read_blob_bytes(
            self.flash.as_deref(),
            &state,
            namespace,
            key,
            "embedded_store_blob_read",
        )
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    fn put_blob(&self, namespace: &str, key: &str, value: &[u8]) -> Result<()> {
        enforce_logical_key_budget(self.capacity, namespace, key, "embedded_store_blob_write")?;
        let mut state = self.lock_state()?;
        state.require_outside_turn_batch()?;
        let address = (namespace.to_string(), key.to_string());
        let current_bytes = state.blob_lengths.values().copied().sum::<usize>();
        let previous = state.blob_lengths.get(&address).copied().unwrap_or(0);
        let next_bytes = current_bytes
            .saturating_sub(previous)
            .saturating_add(value.len());
        if next_bytes > self.capacity.blob_max_bytes {
            return Err(store_budget_error(format!(
                "blob bytes {} exceed {}",
                next_bytes, self.capacity.blob_max_bytes
            )));
        }
        if let Some(flash) = &self.flash {
            flash.write_blob_direct(namespace, key, Some(value))?;
        } else {
            state.volatile_blobs.insert(address.clone(), value.to_vec());
        }
        state.blob_lengths.insert(address, value.len());
        Ok(())
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    fn delete_blob(&self, namespace: &str, key: &str) -> Result<bool> {
        enforce_logical_key_budget(self.capacity, namespace, key, "embedded_store_blob_delete")?;
        let mut state = self.lock_state()?;
        state.require_outside_turn_batch()?;
        let address = (namespace.to_string(), key.to_string());
        if !state.blob_lengths.contains_key(&address) {
            return Ok(false);
        }
        if let Some(flash) = &self.flash {
            flash.write_blob_direct(namespace, key, None)?;
        }
        state.blob_lengths.remove(&address);
        state.volatile_blobs.remove(&address);
        Ok(true)
    }

    fn list_blob_keys(&self, namespace: &str) -> Result<Vec<String>> {
        enforce_logical_key_budget(self.capacity, namespace, "", "embedded_store_blob_list")?;
        let mut keys = self
            .lock_state()?
            .blob_lengths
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
                "event lineage items {} exceed {}",
                events.len(),
                self.capacity.event_log_max_items
            )));
        }
        let mut event_ids = BTreeSet::new();
        for event in events {
            enforce_event_key_budget(self.capacity, event, "embedded_store_snapshot_import")?;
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
                    "embedded_store_snapshot_import",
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
                    "embedded_store_snapshot_import",
                )?;
                Ok((blob.namespace.clone(), blob.key.clone()))
            })
            .try_collect_btree_set()?;

        let mut state = self.lock_state()?;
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
                .blob_lengths
                .iter()
                .filter(|((namespace, _key), _len)| {
                    !blob_namespace_set.contains(namespace.as_str())
                })
                .map(|(_key, len)| *len),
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
            .blob_lengths
            .keys()
            .filter(|(namespace, key)| {
                blob_namespace_set.contains(namespace.as_str())
                    && !blob_snapshot_keys.contains(&(namespace.clone(), key.clone()))
            })
            .count();

        let mut retained_flash_blobs = BTreeMap::new();
        if let Some(flash) = &self.flash {
            for (ns, key) in state.blob_lengths.keys() {
                if !blob_namespace_set.contains(ns.as_str()) {
                    if let Some(bytes) =
                        flash.read_blob_entry(ns, key, "embedded_store_snapshot_import")?
                    {
                        retained_flash_blobs.insert((ns.clone(), key.clone()), bytes);
                    }
                }
            }
            for blob in blobs {
                retained_flash_blobs.insert(
                    (blob.namespace.clone(), blob.key.clone()),
                    blob.value.clone(),
                );
            }
        }

        let mut next_json = state.json.clone();
        next_json
            .retain(|(namespace, _key), _value| !json_namespace_set.contains(namespace.as_str()));
        for doc in json_docs {
            let boxed = encode_json_box(&doc.value, "embedded_store_snapshot_import")?;
            next_json.insert((doc.namespace.clone(), doc.key.clone()), boxed);
        }
        let mut next_blob_lengths = state.blob_lengths.clone();
        next_blob_lengths
            .retain(|(namespace, _key), _len| !blob_namespace_set.contains(namespace.as_str()));
        let mut next_volatile_blobs = if self.flash.is_none() {
            let mut copy = state.volatile_blobs.clone();
            copy.retain(|(namespace, _key), _value| {
                !blob_namespace_set.contains(namespace.as_str())
            });
            copy
        } else {
            BTreeMap::new()
        };
        for blob in blobs {
            let address = (blob.namespace.clone(), blob.key.clone());
            next_blob_lengths.insert(address.clone(), blob.value.len());
            if self.flash.is_none() {
                next_volatile_blobs.insert(address, blob.value.clone());
            }
        }
        let next_events = events.to_vec();
        if let Some(flash) = &self.flash {
            // Compact any pending WAL frames of the previous state first so `wal.log` is gone
            // before `snap.b` atomically switches to the replacement snapshot.
            flash.checkpoint_if_needed(&state.json, &state.events, true)?;
            flash.replace_all_direct(&next_json, &retained_flash_blobs, &next_events)?;
        }
        state.json = next_json;
        state.blob_lengths = next_blob_lengths;
        state.volatile_blobs = next_volatile_blobs;
        state.events = next_events;
        state.event_ids = event_ids;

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

struct EmbeddedScopedView<'a> {
    state: &'a EmbeddedStoreState,
    json_map: &'a BTreeMap<(String, String), Value>,
    flash: Option<&'a EmbeddedFlashStore>,
}

impl super::scoped_projection_plan::ScopedProjectionBackendView for EmbeddedScopedView<'_> {
    fn get_json(&mut self, namespace: &str, key: &str) -> Result<Option<Value>> {
        Ok(self.json_map.get(&(namespace.into(), key.into())).cloned())
    }

    fn json_exists(&mut self, namespace: &str, key: &str) -> Result<bool> {
        Ok(self
            .state
            .json
            .contains_key(&(namespace.into(), key.into())))
    }

    fn load_actual_projection(
        &mut self,
        request: &crate::StoreScopedProjectionReplaceRequest,
        capacity: StoreCapacityBudget,
    ) -> Result<crate::StoreScopedProjection> {
        super::platform::scoped_projection_source::actual_projection(
            request,
            capacity,
            self.json_map,
            &self.state.events,
        )
    }

    fn blob_len(&mut self, namespace: &str, key: &str) -> Result<Option<usize>> {
        Ok(self
            .state
            .blob_lengths
            .get(&(namespace.into(), key.into()))
            .copied())
    }

    fn read_old_visual_blob(&mut self, key: &str) -> Result<Option<Vec<u8>>> {
        read_blob_bytes(
            self.flash,
            self.state,
            super::perception::PERCEPTION_MEDIA_NAMESPACE,
            key,
            "store_scoped_visual_media",
        )
    }

    fn event_id_exists(&mut self, event_id: &str) -> Result<bool> {
        Ok(self.state.event_ids.contains(event_id))
    }

    fn whole_store_pre_usage(&self) -> Option<StoreBackendUsage> {
        Some(StoreBackendUsage {
            kv_entries: self
                .state
                .json
                .len()
                .saturating_add(self.state.blob_lengths.len()),
            blob_bytes: self.state.blob_lengths.values().copied().sum(),
            event_count: self.state.events.len(),
        })
    }
}

impl EmbeddedStoreEngine {
    fn read_scoped_projection_internal(
        &self,
        request: &crate::StoreScopedProjectionRequest,
        capacity: StoreCapacityBudget,
        include_visual_media: bool,
        include_transcript_blobs: bool,
    ) -> Result<super::engine::StoreScopedVisualMediaProjection> {
        let state = self.lock_state()?;
        let json_map = materialize_value_map(&state.json, "store_scoped_projection")?;
        let projection =
            read_scoped_projection_from_parts(request, capacity, &json_map, &state.events)?;
        let tx_blobs = if include_transcript_blobs {
            super::unified_transcript::collect_settled_v32_transcript_blobs_under_fence(
                &projection.json_docs,
                capacity,
                |key, remaining| {
                    let ns = super::unified_transcript::CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE;
                    if state
                        .blob_lengths
                        .get(&(ns.into(), key.into()))
                        .is_some_and(|len| *len > remaining)
                    {
                        return Err(Error::config(
                            "store_scoped_transcript_blob",
                            "selected transcript blob exceeds pinned read budget",
                        ));
                    }
                    read_blob_bytes(
                        self.flash.as_deref(),
                        &state,
                        ns,
                        key,
                        "store_scoped_transcript_blob",
                    )
                },
            )?
        } else {
            Vec::new()
        };
        let tx_blob_bytes = tx_blobs.iter().map(|blob| blob.value.len()).sum::<usize>();
        let mut visual_capacity = capacity;
        visual_capacity.blob_max_bytes = capacity.blob_max_bytes.saturating_sub(tx_blob_bytes);
        let mut selected = if include_visual_media {
            super::engine::collect_scoped_visual_media_under_fence(
                projection,
                visual_capacity,
                |key, remaining| {
                    let ns = super::perception::PERCEPTION_MEDIA_NAMESPACE;
                    if state
                        .blob_lengths
                        .get(&(ns.into(), key.into()))
                        .is_some_and(|len| *len > remaining)
                    {
                        return Err(Error::config(
                            "store_scoped_visual_media",
                            "selected media bytes exceed pinned read budget",
                        ));
                    }
                    read_blob_bytes(
                        self.flash.as_deref(),
                        &state,
                        ns,
                        key,
                        "store_scoped_visual_media",
                    )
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

    fn replace_scoped_projection_internal(
        &self,
        request: &crate::StoreScopedProjectionReplaceRequest,
        media_blobs: Option<&[StoreSnapshotBlob]>,
        admission: &StoreTransactionAdmission,
    ) -> Result<crate::StoreScopedProjectionReplaceReport> {
        let mut state = self.lock_state()?;
        state.require_outside_turn_batch()?;
        admission.validate_inside_engine_fence(self.capacity, &self.admission_authority)?;
        let json_map = materialize_value_map(&state.json, "store_scoped_projection")?;
        let plan = {
            let mut view = EmbeddedScopedView {
                state: &state,
                json_map: &json_map,
                flash: self.flash.as_deref(),
            };
            super::scoped_projection_plan::plan_scoped_projection_replace(
                request,
                media_blobs,
                admission,
                &mut view,
            )?
        };
        drop(json_map);

        let encoded_json = request
            .json_docs
            .iter()
            .chain(&plan.source_closure.documents)
            .map(|doc| {
                let boxed = encode_json_box(&doc.value, "store_scoped_projection")?;
                Ok((doc.namespace.clone(), doc.key.clone(), boxed))
            })
            .collect::<Result<Vec<_>>>()?;

        let mut next_event_vec: Vec<MemoryStoreEvent> = state
            .events
            .iter()
            .filter(|event| !plan.deleted_event_ids.contains(&event.event_id))
            .cloned()
            .collect();
        next_event_vec.extend(request.events.iter().cloned());
        next_event_vec.extend(plan.source_closure.events.iter().cloned());

        if let Some(flash) = &self.flash {
            let mut records = Vec::new();
            for (namespace, key) in &plan.deleted_json {
                records.push(EmbeddedRedoRecord::DeleteJson {
                    namespace: namespace.clone(),
                    key: key.clone(),
                });
            }
            for (namespace, key, raw_json) in &encoded_json {
                records.push(EmbeddedRedoRecord::PutJson {
                    namespace: namespace.clone(),
                    key: key.clone(),
                    raw_json: raw_json.to_vec(),
                });
            }
            for (namespace, key) in &plan.deleted_blobs {
                records.push(EmbeddedRedoRecord::DeleteBlob {
                    namespace: namespace.clone(),
                    key: key.clone(),
                });
            }
            for blob in &plan.incoming_blobs {
                records.push(EmbeddedRedoRecord::PutBlob {
                    namespace: blob.namespace.clone(),
                    key: blob.key.clone(),
                    bytes: blob.value.clone(),
                });
            }
            records.push(EmbeddedRedoRecord::ReplaceEvents {
                events: next_event_vec.clone(),
            });
            let wal = EmbeddedRedoWal {
                transaction_id: format!("scoped_replace:{}", admission.report_id()),
                records,
            };
            flash.commit_with_checkpoint(&wal, Some((&state.json, &state.events)))?;
        }

        for address in &plan.deleted_blobs {
            state.blob_lengths.remove(address);
            state.volatile_blobs.remove(address);
        }
        for blob in plan.incoming_blobs {
            let address = (blob.namespace, blob.key);
            state.blob_lengths.insert(address.clone(), blob.value.len());
            if self.flash.is_none() {
                state.volatile_blobs.insert(address, blob.value);
            }
        }
        for address in &plan.deleted_json {
            state.json.remove(address);
        }
        for (namespace, key, boxed) in encoded_json {
            state.json.insert((namespace, key), boxed);
        }
        state.events = next_event_vec;
        state.event_ids = state
            .events
            .iter()
            .map(|event| event.event_id.clone())
            .collect();
        Ok(crate::StoreScopedProjectionReplaceReport {
            admission_report_id: admission.report_id().to_string(),
            deleted_json: plan.deleted_json.len(),
            inserted_json: request.json_docs.len(),
            deleted_events: plan.deleted_event_ids.len(),
            inserted_events: request.events.len(),
        })
    }
}
