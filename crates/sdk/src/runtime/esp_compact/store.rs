//! Compact ESP Store. Persistent data lives in checked, immutable Flash pages.

mod subject_authority;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{SystemTime, UNIX_EPOCH};

use bm_core::budget::{RuntimeBudgetAuthority, RuntimeBudgetReport};
use bm_core::memory::{
    MemoryMutationOperationIdentity, MemoryMutationReceipt, MemoryTurnProjectionReceiptV2,
};
use bm_core::resource::{RuntimeResourceProbe, RuntimeResourceSnapshot};
use bm_core::{Error, Result};
use serde::de::DeserializeOwned;
use serde::Serialize;
use sha2::{Digest, Sha256};

use super::paged_store::{PageGate, Pages, ReadLimits, WritePurpose};
use crate::runtime::metric_events::{materialize_metric_event_source, StoreMetricEventSourceRead};
use crate::runtime::procedural_store::signer::{
    authority_key, ProceduralSelectionAuthority, ProceduralSelectionSigner, NAMESPACE as SIGNER_NS,
};
use crate::storage::config::{
    budget_error, enforce_event_key_budget, enforce_logical_key_budget,
    open_runtime_budget_authority, resolve_store_capacity, StoreBackendConfig, StoreBackendKind,
    StoreCapacityBudget,
};
use crate::storage::embedded::vfs::normalize_vfs_path;
use crate::storage::error::{StoreOpenReport, StoreRepairReport};
use crate::storage::schema::{STORE_SCHEMA_ID, STORE_SCHEMA_VERSION};
use crate::storage::types::{MemoryStoreEvent, MemoryStoreEventKind, StoreEventScope};
use crate::StoreMountMode;

/// Governed logical edits consumed by the compact store atomically.
pub(crate) enum CompactMutation {
    PutJson {
        namespace: String,
        key: String,
        raw_json: Vec<u8>,
    },
    DeleteJson {
        namespace: String,
        key: String,
    },
}

#[derive(Default)]
struct Gates {
    authority: std::sync::RwLock<usize>,
    io: Arc<Mutex<PageGate>>,
    transcript: Arc<Mutex<()>>,
    learning_wake_registry: crate::learning_wake::LearningWakeRegistry,
}

static COMPACT_ROOT_GATES: OnceLock<Mutex<BTreeMap<PathBuf, Weak<Gates>>>> = OnceLock::new();

#[derive(Default)]
struct CompactStoreRamState {
    json: BTreeMap<(String, String), Box<[u8]>>,
    events: Vec<MemoryStoreEvent>,
}

struct CompactEspStoreCore {
    incarnation: u64,
    config: StoreBackendConfig,
    open_report: StoreOpenReport,
    capacity: StoreCapacityBudget,
    budget_authority: Arc<RuntimeBudgetAuthority>,
    store_authority_digest: String,
    flash: Option<Pages>,
    gates: Arc<Gates>,
    governance_current_binding:
        Arc<Mutex<Option<bm_core::memory::PostTurnGovernanceExecutionBindingV1>>>,
    cursor_seed: OnceLock<crate::runtime::transcript_store::cursor::MountCursorSeed>,
    state: Mutex<CompactStoreRamState>,
}

#[derive(Clone)]
pub struct CompactEspStore {
    binding: Option<Arc<subject_authority::Binding>>,
    core: Arc<CompactEspStoreCore>,
    event_scope: StoreEventScope,
}

pub(super) fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(1)
        .max(1)
}

fn acquire_gate(root: &Path) -> Result<Arc<Gates>> {
    let reg = COMPACT_ROOT_GATES.get_or_init(|| Mutex::new(BTreeMap::new()));
    let mut map = reg
        .lock()
        .map_err(|_| Error::config_code("embedded_store_open", "root_gate_poisoned"))?;
    map.retain(|_, w| w.strong_count() > 0);
    if let Some(existing) = map.get(root).and_then(Weak::upgrade) {
        return Ok(existing);
    }
    let gate = Arc::new(Gates::default());
    map.insert(root.to_path_buf(), Arc::downgrade(&gate));
    Ok(gate)
}

impl CompactEspStore {
    pub(super) fn learning_wake_registry(&self) -> &crate::learning_wake::LearningWakeRegistry {
        &self.core.gates.learning_wake_registry
    }

    pub(super) fn governance_current_binding_arc(
        &self,
    ) -> Arc<Mutex<Option<bm_core::memory::PostTurnGovernanceExecutionBindingV1>>> {
        Arc::clone(&self.core.governance_current_binding)
    }

    #[inline(never)]
    pub fn open(config: StoreBackendConfig) -> Result<Self> {
        Self::open_internal(config, None)
    }

    #[inline(never)]
    pub fn open_in_memory(config: StoreBackendConfig) -> Result<Self> {
        if config.backend() != StoreBackendKind::InMemory {
            return Err(Error::config_code(
                "store_backend_config",
                "expected_in_memory_backend",
            ));
        }
        Self::open_internal(config, None)
    }

    #[inline(never)]
    pub fn open_with_firmware_resource_probe(
        config: StoreBackendConfig,
        probe: Arc<dyn RuntimeResourceProbe>,
    ) -> Result<Self> {
        Self::open_internal(config, Some(probe))
    }

    #[inline(never)]
    fn open_internal(
        config: StoreBackendConfig,
        probe: Option<Arc<dyn RuntimeResourceProbe>>,
    ) -> Result<Self> {
        let now_secs = now_unix_secs();
        let authority = Self::open_authority(&config, probe, now_secs)?;
        let capacity = resolve_store_capacity(&authority);
        let store_authority_digest = Self::compute_store_authority_digest(&config);
        let (gates, flash, mount_mode, repair) = if let Some(root) = config.data_path() {
            let root = normalize_vfs_path(root);
            let gates = acquire_gate(&root)?;
            let pages = Pages::new(
                &config,
                config.resolve_embedded_storage_io(&root),
                Arc::clone(&gates.io),
                Arc::clone(&authority),
            );
            let mut epoch = gates
                .authority
                .write()
                .map_err(|_| Error::config_code("subject_authority", "gate_poisoned"))?;
            let (mode, report, _fresh) = pages.mount(&authority.current_report_shared(now_secs))?;
            *epoch = epoch
                .checked_add(1)
                .ok_or_else(|| Error::config_code("subject_authority", "epoch_exhausted"))?;
            drop(epoch);
            (gates, Some(pages), mode, report)
        } else {
            (
                Arc::new(Gates::default()),
                None,
                StoreMountMode::ReadWrite,
                StoreRepairReport::clean(),
            )
        };
        let event_scope = config.event_scope().clone();
        let backend = config.backend().as_str().to_owned();
        let incarnation = match &flash {
            Some(pages) => pages.store_incarnation()?,
            None => {
                let mut bytes = [0; 8];
                getrandom::fill(&mut bytes)
                    .map_err(|_| Error::config_code("subject_authority", "entropy_unavailable"))?;
                u64::from_be_bytes(bytes).max(1)
            }
        };
        let store = Self {
            binding: None,
            core: Arc::new(CompactEspStoreCore {
                incarnation,
                config,
                open_report: StoreOpenReport {
                    backend,
                    schema_id: STORE_SCHEMA_ID.to_owned(),
                    schema_version: STORE_SCHEMA_VERSION,
                    mount_mode,
                    repair,
                    sqlite: None,
                },
                capacity,
                budget_authority: authority,
                store_authority_digest,
                flash,
                gates,
                governance_current_binding: Arc::default(),
                cursor_seed: OnceLock::new(),
                state: Mutex::new(CompactStoreRamState::default()),
            }),
            event_scope,
        };
        Ok(store)
    }

    #[inline(never)]
    fn open_authority(
        config: &StoreBackendConfig,
        probe: Option<Arc<dyn RuntimeResourceProbe>>,
        now: u64,
    ) -> Result<Arc<RuntimeBudgetAuthority>> {
        Ok(Arc::new(open_runtime_budget_authority(config, probe, now)?))
    }

    #[inline(never)]
    fn compute_store_authority_digest(config: &StoreBackendConfig) -> String {
        let mut hasher = Sha256::new();
        hasher.update(b"compact-esp-store-authority\0");
        hasher.update(config.backend().as_str().as_bytes());
        hasher.update(b"\0");
        if let Some(p) = config.data_path() {
            hasher.update(p.as_os_str().to_string_lossy().as_bytes());
        } else {
            let mut nonce = [0u8; 16];
            let _ = getrandom::fill(&mut nonce);
            hasher.update(nonce);
        }
        format!("sha256:{:x}", hasher.finalize())
    }

    pub(super) fn transcript_guard(&self) -> Result<std::sync::MutexGuard<'_, ()>> {
        self.core
            .gates
            .transcript
            .lock()
            .map_err(|_| Error::config_code("compact_esp_page_store", "transcript_gate_poisoned"))
    }

    pub(super) fn mount_keyring(
        &self,
        space: &str,
        now: u64,
    ) -> Result<crate::runtime::transcript_store::cursor::TranscriptQueryKeyringV1> {
        let seed = &self.core.cursor_seed;
        if seed.get().is_none() {
            let _ = seed.set(crate::runtime::transcript_store::cursor::MountCursorSeed::new()?);
        }
        Ok(seed
            .get()
            .expect("initialized mount secret")
            .keyring(space, now))
    }

    pub fn checkpoint_wal_if_needed(&self, reclaim: bool) -> Result<bool> {
        let _guard = self.authority_guard()?;
        match &self.core.flash {
            Some(pages) => pages.checkpoint(
                self.admitted_budget()?.as_ref(),
                if reclaim {
                    WritePurpose::Reclamation
                } else {
                    WritePurpose::Ordinary
                },
            ),
            None => Ok(false),
        }
    }

    pub fn with_runtime_event_scope(&self, event_scope: StoreEventScope) -> Self {
        Self {
            binding: self.binding.clone(),
            core: Arc::clone(&self.core),
            event_scope,
        }
    }

    pub fn event_scope(&self) -> &StoreEventScope {
        &self.event_scope
    }

    pub fn config(&self) -> &StoreBackendConfig {
        &self.core.config
    }

    pub fn open_report(&self) -> &StoreOpenReport {
        &self.core.open_report
    }

    pub fn capacity(&self) -> StoreCapacityBudget {
        self.core.capacity
    }

    pub fn store_authority_digest(&self) -> &str {
        &self.core.store_authority_digest
    }

    pub fn runtime_budget_authority(&self) -> Arc<RuntimeBudgetAuthority> {
        Arc::clone(&self.core.budget_authority)
    }

    pub fn current_runtime_budget(&self, now_secs: u64) -> RuntimeBudgetReport {
        self.core.budget_authority.current_report(now_secs)
    }

    #[inline(never)]
    pub fn refresh_runtime_resource_snapshot(
        &self,
        now_secs: u64,
    ) -> Result<RuntimeResourceSnapshot> {
        self.core
            .budget_authority
            .refresh_shared(now_secs)
            .map(|r| r.resource_snapshot.clone())
    }

    #[inline(never)]
    pub fn refresh_runtime_resource_snapshot_if_stale(&self, now_secs: u64) -> Result<()> {
        let snap = self.core.budget_authority.current_snapshot(now_secs);
        if snap.stale || snap.is_expired(now_secs) {
            let _ = self.refresh_runtime_resource_snapshot(now_secs)?;
        }
        Ok(())
    }

    pub fn read_metric_events(
        &self,
        capacity: StoreCapacityBudget,
    ) -> Result<StoreMetricEventSourceRead> {
        let _guard = self.authority_guard()?;
        if let Some(pages) = &self.core.flash {
            let mut capacity = capacity;
            capacity.snapshot_max_bytes =
                capacity.snapshot_max_bytes.min(self.read_output_budget()?);
            return pages.events(capacity);
        }
        let state = self.core.state.lock().unwrap_or_else(|e| e.into_inner());
        materialize_metric_event_source(&state.events, capacity)
    }

    pub fn read_sqlite_metric_events(
        _root: &Path,
        _capacity: StoreCapacityBudget,
    ) -> Result<StoreMetricEventSourceRead> {
        Err(Error::config_code(
            "runtime_metrics_event_store_root",
            "external_sqlite_metric_store_unsupported_on_esp",
        ))
    }

    fn admitted_budget(&self) -> Result<Arc<RuntimeBudgetReport>> {
        let authority = &self.core.budget_authority;
        crate::runtime::RuntimeBudgetLease::active_report_shared(authority)
            .or_else(|| authority.cached_report_shared(now_unix_secs()))
            .ok_or_else(|| {
                Error::config_code("runtime_budget_admission", "observation_requires_refresh")
            })
    }

    pub(super) fn read_output_budget(&self) -> Result<usize> {
        if self.core.flash.is_none() {
            return Ok(self.core.capacity.snapshot_max_bytes);
        }
        let report = self.admitted_budget()?;
        Ok(ReadLimits::from_report(&report)?
            .output
            .min(self.core.capacity.snapshot_max_bytes))
    }

    #[inline(never)]
    pub(super) fn compaction_record_budget(&self, held: usize, largest: usize) -> Result<usize> {
        let report = self.admitted_budget()?;
        Ok(ReadLimits::with_scratch(&report, held, largest)?
            .output
            .min(self.core.capacity.snapshot_max_bytes))
    }

    pub fn get_raw(&self, namespace: &str, key: &str) -> Result<Option<Box<[u8]>>> {
        self.get_raw_with_limit(namespace, key, usize::MAX)
    }

    fn get_raw_with_limit(
        &self,
        namespace: &str,
        key: &str,
        max: usize,
    ) -> Result<Option<Box<[u8]>>> {
        let _guard = self.authority_guard()?;
        self.raw_locked(namespace, key, max)
    }

    fn raw_locked(&self, namespace: &str, key: &str, max: usize) -> Result<Option<Box<[u8]>>> {
        if let Some(pages) = &self.core.flash {
            return pages.raw(namespace, key, self.read_output_budget()?.min(max));
        }
        let state = self.core.state.lock().unwrap_or_else(|e| e.into_inner());
        let value = state.json.get(&(namespace.to_owned(), key.to_owned()));
        if value.is_some_and(|bytes| bytes.len() > max) {
            return Err(Error::config_code(
                "store_medium_capacity",
                "record_exceeds_working_set",
            ));
        }
        Ok(value.cloned())
    }

    #[inline(always)]
    pub fn get_json_boxed<T: DeserializeOwned>(
        &self,
        namespace: &str,
        key: &str,
    ) -> Result<Option<Box<T>>> {
        self.get_json_boxed_with_limit(namespace, key, usize::MAX)
    }

    #[inline(never)]
    pub(super) fn get_json_boxed_with_limit<T: DeserializeOwned>(
        &self,
        namespace: &str,
        key: &str,
        max: usize,
    ) -> Result<Option<Box<T>>> {
        let Some(raw) = self.get_raw_with_limit(namespace, key, max)? else {
            return Ok(None);
        };
        bm_core::compact_runtime::json::from_slice::<Box<T>>(&raw)
            .map(Some)
            .map_err(|e| Error::config("compact_esp_store_decode", e.to_string()))
    }

    pub fn get_json<T: DeserializeOwned>(&self, namespace: &str, key: &str) -> Result<Option<T>> {
        Ok(self.get_json_boxed::<T>(namespace, key)?.map(|b| *b))
    }

    pub fn list_raw_prefix(
        &self,
        namespace: &str,
        prefix: &str,
        limit: usize,
    ) -> Result<Vec<(String, Box<[u8]>)>> {
        self.list_after(namespace, prefix, None, limit)
    }

    pub(super) fn list_after(
        &self,
        namespace: &str,
        prefix: &str,
        after: Option<&str>,
        limit: usize,
    ) -> Result<Vec<(String, Box<[u8]>)>> {
        let _guard = self.authority_guard()?;
        if let Some(pages) = &self.core.flash {
            return pages.list(namespace, prefix, after, limit, self.read_output_budget()?);
        }
        use std::ops::Bound::{Excluded, Included, Unbounded};
        let start = match after {
            Some(cursor) if cursor >= prefix => Excluded((namespace.to_owned(), cursor.to_owned())),
            _ => Included((namespace.to_owned(), prefix.to_owned())),
        };
        let state = self.core.state.lock().unwrap_or_else(|e| e.into_inner());
        Ok(state
            .json
            .range((start, Unbounded))
            .take_while(|((ns, key), _)| ns == namespace && key.starts_with(prefix))
            .take(limit)
            .map(|((_, key), raw)| (key.clone(), raw.clone()))
            .collect())
    }

    #[inline(never)]
    pub fn list_json_prefix_boxed<T: DeserializeOwned>(
        &self,
        namespace: &str,
        prefix: &str,
        limit: usize,
    ) -> Result<Vec<(String, Box<T>)>> {
        let raws = self.list_raw_prefix(namespace, prefix, limit)?;
        let mut out = Vec::with_capacity(raws.len());
        for (k, raw) in raws {
            let val = bm_core::compact_runtime::json::from_slice::<Box<T>>(&raw)
                .map_err(|e| Error::config("compact_esp_store_decode", e.to_string()))?;
            out.push((k, val));
        }
        Ok(out)
    }

    #[inline(never)]
    pub fn list_json_prefix<T: DeserializeOwned>(
        &self,
        namespace: &str,
        prefix: &str,
        limit: usize,
    ) -> Result<Vec<(String, T)>> {
        let boxed = self.list_json_prefix_boxed::<T>(namespace, prefix, limit)?;
        Ok(boxed.into_iter().map(|(k, b)| (k, *b)).collect())
    }

    pub fn count_namespace(&self, namespace: &str, prefix: &str) -> Result<usize> {
        let _guard = self.authority_guard()?;
        if let Some(pages) = &self.core.flash {
            self.read_output_budget()?;
            return pages.count(namespace, prefix);
        }
        let state = self.core.state.lock().unwrap_or_else(|e| e.into_inner());
        Ok(state
            .json
            .keys()
            .filter(|(ns, key)| ns == namespace && key.starts_with(prefix))
            .count())
    }

    #[inline(never)]
    pub fn list_keys_prefix(&self, namespace: &str, prefix: &str) -> Result<Vec<String>> {
        let _guard = self.authority_guard()?;
        if let Some(pages) = &self.core.flash {
            let limit = self.read_output_budget()?;
            return pages.keys(namespace, prefix, limit);
        }
        use std::ops::Bound::{Included, Unbounded};
        let start = Included((namespace.to_owned(), prefix.to_owned()));
        let state = self.core.state.lock().unwrap_or_else(|e| e.into_inner());
        Ok(state
            .json
            .range((start, Unbounded))
            .take_while(|((ns, key), _)| ns == namespace && key.starts_with(prefix))
            .map(|((_, key), _)| key.clone())
            .collect())
    }

    #[cfg(test)]
    pub(super) fn flash_keys_with_limit(
        &self,
        namespace: &str,
        prefix: &str,
        byte_limit: usize,
    ) -> Result<Vec<String>> {
        self.core
            .flash
            .as_ref()
            .expect("flash backend required")
            .keys(namespace, prefix, byte_limit)
    }

    #[inline(never)]
    pub fn state_digest(&self) -> Result<String> {
        let _guard = self.authority_guard()?;
        if let Some(pages) = &self.core.flash {
            return pages.state_digest();
        }
        let state = self.core.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut hasher = Sha256::new();
        hasher.update(b"compact-esp-state-v1\0");
        for ((ns, key), raw) in &state.json {
            hasher.update((ns.len() as u32).to_be_bytes());
            hasher.update(ns.as_bytes());
            hasher.update((key.len() as u32).to_be_bytes());
            hasher.update(key.as_bytes());
            hasher.update((raw.len() as u32).to_be_bytes());
            hasher.update(raw);
        }
        Ok(format!("{:x}", hasher.finalize()))
    }

    #[inline(never)]
    pub(crate) fn put_json_serialized<T: Serialize>(
        namespace: &str,
        key: &str,
        value: &T,
    ) -> Result<CompactMutation> {
        let raw_json = bm_core::compact_runtime::json::to_vec(value)
            .map_err(|e| Error::config("compact_esp_store_encode", e.to_string()))?;
        Ok(CompactMutation::PutJson {
            namespace: namespace.to_owned(),
            key: key.to_owned(),
            raw_json,
        })
    }

    #[inline(never)]
    pub(crate) fn commit_records(
        &self,
        _transaction_id: &str,
        records: Vec<CompactMutation>,
        events: Vec<MemoryStoreEvent>,
    ) -> Result<()> {
        self.apply_records(records, events, WritePurpose::Ordinary)
    }

    pub(super) fn commit_reclamation(&self, records: Vec<CompactMutation>) -> Result<()> {
        self.apply_records(records, Vec::new(), WritePurpose::Reclamation)
    }

    #[inline(never)]
    fn apply_records(
        &self,
        records: Vec<CompactMutation>,
        events: Vec<MemoryStoreEvent>,
        purpose: WritePurpose,
    ) -> Result<()> {
        Self::check_namespace(&records)?;
        let _guard = self.authority_guard()?;
        self.apply_locked(records, events, purpose)
    }

    fn apply_locked(
        &self,
        records: Vec<CompactMutation>,
        events: Vec<MemoryStoreEvent>,
        purpose: WritePurpose,
    ) -> Result<()> {
        if let Some(pages) = &self.core.flash {
            return pages.commit(
                self.admitted_budget()?.as_ref(),
                self.core.capacity,
                &records,
                &events,
                purpose,
            );
        }
        if let Ok(report) = self.admitted_budget() {
            if records.len() > report.store_working_set.max_transaction_addresses
                || events.len() > report.store_working_set.max_transaction_events
            {
                return Err(Error::config_code(
                    "store_medium_capacity",
                    "transaction_item_working_set_exceeded",
                ));
            }
        }
        let mut state = self.core.state.lock().unwrap_or_else(|e| e.into_inner());
        let cap = self.core.capacity;
        let before_count = state.json.len();
        let mut next_count = before_count;
        for rec in &records {
            match rec {
                CompactMutation::PutJson {
                    namespace,
                    key,
                    raw_json,
                } => {
                    enforce_logical_key_budget(cap, namespace, key, "memory_write_transaction")?;
                    if raw_json.len() > cap.snapshot_max_bytes {
                        return Err(budget_error("JSON value exceeds snapshot budget"));
                    }
                    if !state.json.contains_key(&(namespace.clone(), key.clone())) {
                        next_count = next_count.saturating_add(1);
                    }
                }
                CompactMutation::DeleteJson { namespace, key } => {
                    if state.json.contains_key(&(namespace.clone(), key.clone())) {
                        next_count = next_count.saturating_sub(1);
                    }
                }
            }
        }
        if next_count > cap.kv_max_entries
            && !(purpose == WritePurpose::Reclamation && next_count <= before_count)
        {
            return Err(budget_error("compact store KV entry ceiling exceeded"));
        }
        for ev in &events {
            enforce_event_key_budget(cap, ev, "memory_write_transaction")?;
        }
        for record in records {
            match record {
                CompactMutation::PutJson {
                    namespace,
                    key,
                    raw_json,
                } => {
                    state
                        .json
                        .insert((namespace, key), raw_json.into_boxed_slice());
                }
                CompactMutation::DeleteJson { namespace, key } => {
                    state.json.remove(&(namespace, key));
                }
            }
        }
        state.events.extend(events);
        let discard = state
            .events
            .len()
            .saturating_sub(cap.event_log_max_items.max(16));
        state.events.drain(..discard);
        Ok(())
    }

    #[inline(never)]
    pub fn trim_ordinary_events(&self, keep_max: usize) -> Result<usize> {
        let _guard = self.authority_guard()?;
        if let Some(pages) = &self.core.flash {
            return pages.trim(
                self.admitted_budget()?.as_ref(),
                keep_max,
                self.core.capacity.snapshot_max_bytes,
            );
        }
        let mut state = self.core.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.events.len() <= keep_max {
            return Ok(0);
        }
        let mut removed = 0usize;
        while state.events.len() > keep_max {
            if let Some(pos) = state
                .events
                .iter()
                .position(|ev| ev.kind == MemoryStoreEventKind::RuntimeLifecycle)
            {
                state.events.remove(pos);
                removed += 1;
            } else {
                break;
            }
        }
        Ok(removed)
    }

    pub(crate) fn prepare_procedural_selection_signer(
        &self,
        memory_space_id: &str,
        now_secs: u64,
    ) -> Result<Option<ProceduralSelectionSigner>> {
        self.core
            .budget_authority
            .current_report_shared(now_unix_secs());
        let _guard = self.transcript_guard()?;
        let key = authority_key(memory_space_id);
        if let Some(existing) = self.get_json::<ProceduralSelectionAuthority>(SIGNER_NS, &key)? {
            existing.validate(&key)?;
            return Ok(Some(ProceduralSelectionSigner::from_authority(existing)));
        }
        if self.open_report().mount_mode == StoreMountMode::ReadOnlyCapacity {
            return Ok(None);
        }
        let fresh = ProceduralSelectionAuthority::fresh(memory_space_id, now_secs.max(1))?;
        let rec = Self::put_json_serialized(SIGNER_NS, &key, &fresh)?;
        self.commit_records(&format!("tx-signer-{key}"), vec![rec], Vec::new())?;
        Ok(Some(ProceduralSelectionSigner::from_authority(fresh)))
    }

    pub fn verify_procedural_selection_receipt(
        &self,
        receipt: &MemoryTurnProjectionReceiptV2,
    ) -> Result<()> {
        let key = authority_key(&receipt.identity.memory_space_id);
        let auth: ProceduralSelectionAuthority =
            self.get_json(SIGNER_NS, &key)?.ok_or_else(|| {
                Error::config_code("procedural_selection_authority", "missing_authority")
            })?;
        auth.validate(&key)?;
        auth.verify(receipt)
    }

    pub fn read_mor_receipt(
        &self,
        identity: &MemoryMutationOperationIdentity,
    ) -> Result<Option<MemoryMutationReceipt>> {
        self.get_json("mor", &identity.storage_key())
    }

    pub(crate) fn build_mor_record(
        identity: &MemoryMutationOperationIdentity,
        receipt: &MemoryMutationReceipt,
    ) -> Result<CompactMutation> {
        Self::put_json_serialized("mor", &identity.storage_key(), receipt)
    }
}
