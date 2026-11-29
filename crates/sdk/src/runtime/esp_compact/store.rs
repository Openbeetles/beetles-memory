//! Compact Append-Only WAL + Snapshot Store for `target-esp` (`Store v21`).
//!
//! Routes all physical persistence through [`EmbeddedStorageIo`], committing each
//! foreground turn via a single sequential `wal.log` frame append and compacting
//! into `snap.b` during idle maintenance.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{SystemTime, UNIX_EPOCH};

use bm_core::budget::{RuntimeBudgetAuthority, RuntimeBudgetReport};
use bm_core::feature_gate::ProfileId;
use bm_core::memory::{
    MemoryMutationOperationIdentity, MemoryMutationReceipt, MemoryTurnProjectionReceiptV2,
};
use bm_core::resource::{RuntimeResourceProbe, RuntimeResourceSnapshot};
use bm_core::{Error, Result};
use serde::de::DeserializeOwned;
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::store_internal::config::{
    enforce_event_key_budget, enforce_logical_key_budget, open_runtime_budget_authority,
    resolve_store_capacity, store_budget_error, StoreBackendConfig, StoreBackendKind,
    StoreCapacityBudget, StorePathBudget,
};
use crate::store_internal::embedded_vfs::normalize_vfs_path;
use crate::store_internal::embedded_wal::{EmbeddedRedoRecord, EmbeddedRedoWal};
use crate::store_internal::error::{StoreOpenReport, StoreRepairReport};
use crate::store_internal::event::{MemoryStoreEvent, MemoryStoreEventKind, StoreEventScope};
use crate::store_internal::manifest::{
    materialize_metric_event_source, StoreMetricEventSourceRead, StoreSchemaManifest,
    STORE_SCHEMA_ID, STORE_SCHEMA_VERSION,
};
use crate::store_internal::procedural_selection::{
    authority_key, ProceduralSelectionAuthority, ProceduralSelectionSigner, NAMESPACE as SIGNER_NS,
};
use crate::store_internal::storage_io::EmbeddedStorageIo;
use crate::store_internal::wal_log::{
    apply_redo_to_ram, decode_compact_snapshot, decode_wal_stream, encode_compact_snapshot,
    encode_wal_frame, SNAPSHOT_FILE, SNAPSHOT_STAGING_FILE, WAL_IDLE_CHECKPOINT_BYTES,
    WAL_IDLE_CHECKPOINT_FRAMES, WAL_LOG_FILE,
};

const MANIFEST_FILE: &str = "mf.j";
const MANIFEST_STAGING_FILE: &str = "mf.t";

static COMPACT_ROOT_GATES: OnceLock<Mutex<BTreeMap<PathBuf, Weak<Mutex<()>>>>> = OnceLock::new();

#[derive(Default)]
struct CompactStoreRamState {
    json: BTreeMap<(String, String), Box<[u8]>>,
    events: Vec<MemoryStoreEvent>,
    event_ids: BTreeSet<String>,
}

struct CompactFlashPersistence {
    io: Arc<dyn EmbeddedStorageIo + Send + Sync>,
    root_gate: Arc<Mutex<()>>,
    wal_stats: Mutex<(usize, usize)>,
    fsync: bool,
    path_budget: StorePathBudget,
}

struct CompactEspStoreCore {
    config: StoreBackendConfig,
    open_report: StoreOpenReport,
    capacity: StoreCapacityBudget,
    budget_authority: Arc<RuntimeBudgetAuthority>,
    store_authority_digest: String,
    flash: Option<CompactFlashPersistence>,
    state: Mutex<CompactStoreRamState>,
}

#[derive(Clone)]
pub struct CompactEspStore {
    core: Arc<CompactEspStoreCore>,
    event_scope: StoreEventScope,
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(1)
        .max(1)
}

fn max_cap(a: StoreCapacityBudget, b: StoreCapacityBudget) -> StoreCapacityBudget {
    StoreCapacityBudget {
        metric_source_max_items: a.metric_source_max_items.max(b.metric_source_max_items),
        event_log_max_items: a.event_log_max_items.max(b.event_log_max_items),
        kv_max_entries: a.kv_max_entries.max(b.kv_max_entries),
        blob_max_bytes: a.blob_max_bytes.max(b.blob_max_bytes),
        snapshot_max_bytes: a.snapshot_max_bytes.max(b.snapshot_max_bytes),
        logical_namespace_max_bytes: a
            .logical_namespace_max_bytes
            .max(b.logical_namespace_max_bytes),
        logical_key_max_bytes: a.logical_key_max_bytes.max(b.logical_key_max_bytes),
        event_record_key_max_bytes: a
            .event_record_key_max_bytes
            .max(b.event_record_key_max_bytes),
        export_max_bytes: a.export_max_bytes.max(b.export_max_bytes),
        import_max_bytes: a.import_max_bytes.max(b.import_max_bytes),
    }
}

fn recovery_ceiling_for(profile: ProfileId, active: StoreCapacityBudget) -> StoreCapacityBudget {
    let base = match profile {
        ProfileId::EspEmbeddedSdk => StoreCapacityBudget::embedded_sdk(),
        ProfileId::EspStandaloneMemory => StoreCapacityBudget::embedded_standalone(),
        _ => StoreCapacityBudget::full(),
    };
    max_cap(base, active)
}

fn acquire_gate(root: &Path) -> Result<Arc<Mutex<()>>> {
    let reg = COMPACT_ROOT_GATES.get_or_init(|| Mutex::new(BTreeMap::new()));
    let mut map = reg
        .lock()
        .map_err(|_| Error::config_code("embedded_store_open", "root_gate_poisoned"))?;
    map.retain(|_, w| w.strong_count() > 0);
    if let Some(existing) = map.get(root).and_then(Weak::upgrade) {
        return Ok(existing);
    }
    let gate = Arc::new(Mutex::new(()));
    map.insert(root.to_path_buf(), Arc::downgrade(&gate));
    Ok(gate)
}

fn validate_rel_path(rel: &str, budget: StorePathBudget) -> Result<()> {
    if rel.len() > budget.max_relative_path_bytes {
        return Err(store_budget_error("embedded relative path exceeds budget"));
    }
    for seg in rel.split('/').filter(|s| !s.is_empty()) {
        let limit = if seg.contains('.') {
            budget.max_file_name_bytes
        } else {
            budget.max_directory_name_bytes
        };
        if seg.len() > limit {
            return Err(store_budget_error("embedded path segment exceeds budget"));
        }
    }
    Ok(())
}

impl CompactFlashPersistence {
    fn check_rel<'a>(&self, rel: &'a str) -> Result<&'a str> {
        validate_rel_path(rel, self.path_budget)?;
        Ok(rel)
    }

    fn write_snapshot_locked(
        &self,
        json: &BTreeMap<(String, String), Box<[u8]>>,
        events: &[MemoryStoreEvent],
    ) -> Result<()> {
        let snap_bytes = encode_compact_snapshot(json, events)?;
        let stg = self.check_rel(SNAPSHOT_STAGING_FILE)?;
        let dst = self.check_rel(SNAPSHOT_FILE)?;
        let wal = self.check_rel(WAL_LOG_FILE)?;
        self.io
            .write_file_atomic(stg, dst, &snap_bytes, self.fsync)?;
        self.io.remove_file_if_present(wal)?;
        *self.wal_stats.lock().unwrap_or_else(|e| e.into_inner()) = (0, 0);
        Ok(())
    }
}

impl CompactEspStore {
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
        let authority = Arc::new(open_runtime_budget_authority(&config, probe, now_secs)?);
        let capacity = resolve_store_capacity(&authority)?;
        let store_authority_digest = Self::compute_store_authority_digest(&config);
        let opened = if let Some(root) = config.data_path().map(Path::to_path_buf) {
            Self::open_persistent_flash(&config, root, capacity, now_secs)?
        } else {
            Box::new((
                None,
                CompactStoreRamState::default(),
                StoreRepairReport::clean(),
            ))
        };
        Self::finish_store_open(
            config,
            authority,
            capacity,
            store_authority_digest,
            now_secs,
            opened,
        )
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

    #[inline(never)]
    fn finish_store_open(
        config: StoreBackendConfig,
        authority: Arc<RuntimeBudgetAuthority>,
        capacity: StoreCapacityBudget,
        store_authority_digest: String,
        now_secs: u64,
        mut opened: Box<(
            Option<CompactFlashPersistence>,
            CompactStoreRamState,
            StoreRepairReport,
        )>,
    ) -> Result<Self> {
        let event_scope = config.event_scope().clone();
        if opened.1.events.is_empty() {
            Self::init_store_open_event(
                &opened.0,
                &mut opened.1,
                &event_scope,
                capacity,
                now_secs,
            )?;
        }
        let backend_str = config.backend().as_str().to_string();
        let (flash, ram, repair) = *opened;
        let open_report = StoreOpenReport {
            backend: backend_str,
            schema_id: STORE_SCHEMA_ID.to_string(),
            repair,
        };
        Ok(Self {
            core: Arc::new(CompactEspStoreCore {
                config,
                open_report,
                capacity,
                budget_authority: authority,
                store_authority_digest,
                flash,
                state: Mutex::new(ram),
            }),
            event_scope,
        })
    }

    #[inline(never)]
    fn init_store_open_event(
        flash: &Option<CompactFlashPersistence>,
        ram: &mut CompactStoreRamState,
        event_scope: &StoreEventScope,
        capacity: StoreCapacityBudget,
        now_secs: u64,
    ) -> Result<()> {
        let open_ev = MemoryStoreEvent::new(
            &format!("store-open-{now_secs}"),
            MemoryStoreEventKind::RuntimeLifecycle,
            event_scope.clone(),
            now_secs,
        )
        .with_plane("store")
        .with_record_key("open");
        if let Some(f) = flash {
            let wal = EmbeddedRedoWal {
                transaction_id: format!("tx-open-{now_secs}"),
                records: vec![EmbeddedRedoRecord::AppendEvents {
                    prefix_len: 0,
                    max_items: capacity.event_log_max_items.max(16),
                    events: vec![open_ev.clone()],
                }],
            };
            let _ = Self::commit_flash_wal(f, &wal)?;
        }
        ram.event_ids.insert(open_ev.event_id.clone());
        ram.events.push(open_ev);
        Ok(())
    }

    #[inline(never)]
    fn open_persistent_flash(
        config: &StoreBackendConfig,
        root: PathBuf,
        capacity: StoreCapacityBudget,
        now_secs: u64,
    ) -> Result<
        Box<(
            Option<CompactFlashPersistence>,
            CompactStoreRamState,
            StoreRepairReport,
        )>,
    > {
        let stage = "embedded_store_open";
        let root = normalize_vfs_path(&root);
        let io = config.resolve_embedded_storage_io(&root);
        io.ensure_dir("")?;
        let gate = acquire_gate(&root)?;
        let recovery_ceiling = recovery_ceiling_for(config.profile(), capacity);
        let flash = CompactFlashPersistence {
            io,
            root_gate: Arc::clone(&gate),
            wal_stats: Mutex::new((0, 0)),
            fsync: config.fsync(),
            path_budget: config.path_budget(),
        };
        let _guard = gate.lock().unwrap_or_else(|e| e.into_inner());
        let mf_stg = flash.check_rel(MANIFEST_STAGING_FILE)?;
        let mf_rel = flash.check_rel(MANIFEST_FILE)?;
        let snap_stg = flash.check_rel(SNAPSHOT_STAGING_FILE)?;
        let snap_rel = flash.check_rel(SNAPSHOT_FILE)?;
        let wal_rel = flash.check_rel(WAL_LOG_FILE)?;
        flash.io.remove_file_if_present(mf_stg)?;

        let mut findings = Vec::new();
        if flash.io.file_exists(snap_stg)? {
            flash.io.remove_file_if_present(snap_stg)?;
            findings.push("discarded_incomplete_staging_snapshot".to_string());
        }

        if let Some(mf_bytes) = flash.io.read_file_optional(mf_rel, 16 * 1024)? {
            let mut mf: StoreSchemaManifest = bm_core::compact_runtime::json::from_slice(&mf_bytes)
                .map_err(|_| Error::config_code("store_rebuild_required", "schema_mismatch"))?;
            if mf.schema_id != STORE_SCHEMA_ID || mf.schema_version != STORE_SCHEMA_VERSION {
                return Err(Error::config_code(
                    "store_rebuild_required",
                    "schema_version_mismatch",
                ));
            }
            mf.validate_against(
                config.backend(),
                config.profile(),
                config.memory_system_kind(),
                "embedded_store_manifest",
            )?;
            mf.last_opened_at_unix_secs = now_secs;
            let encoded_mf = bm_core::compact_runtime::json::to_vec(&mf)
                .map_err(|e| Error::config("embedded_store_manifest", e.to_string()))?;
            flash
                .io
                .write_file_atomic(mf_stg, mf_rel, &encoded_mf, flash.fsync)?;
        } else {
            if flash.io.file_exists(snap_rel)? || flash.io.file_exists(wal_rel)? {
                return Err(Error::config(
                    "embedded_store_manifest",
                    "manifest is missing for a non-empty embedded store",
                ));
            }
            let mf = StoreSchemaManifest::new(config.backend(), config.profile(), now_secs);
            let encoded_mf = bm_core::compact_runtime::json::to_vec(&mf)
                .map_err(|e| Error::config("embedded_store_manifest", e.to_string()))?;
            flash
                .io
                .write_file_atomic(mf_stg, mf_rel, &encoded_mf, flash.fsync)?;
            return Ok(Box::new((
                Some(flash),
                CompactStoreRamState::default(),
                StoreRepairReport::clean(),
            )));
        }

        let max_snap = recovery_ceiling
            .snapshot_max_bytes
            .saturating_mul(4)
            .max(128 * 1024);
        let (mut json, mut events) =
            if let Some(snap_bytes) = flash.io.read_file_optional(snap_rel, max_snap)? {
                decode_compact_snapshot(&snap_bytes, stage)?
            } else {
                (BTreeMap::new(), Vec::new())
            };

        let max_wal = recovery_ceiling
            .import_max_bytes
            .saturating_mul(2)
            .max(128 * 1024);
        if let Some(wal_bytes) = flash.io.read_file_optional(wal_rel, max_wal)? {
            let replay = decode_wal_stream(&wal_bytes)?;
            for frame_wal in &replay.frames {
                apply_redo_to_ram(&mut json, &mut events, &frame_wal.records);
            }
            if replay.truncated_tail {
                findings.push("truncated_incomplete_wal_tail".to_string());
                flash.write_snapshot_locked(&json, &events)?;
            } else {
                *flash.wal_stats.lock().unwrap_or_else(|e| e.into_inner()) =
                    (replay.frames.len(), replay.valid_bytes);
            }
        }

        for (ns, key) in json.keys() {
            enforce_logical_key_budget(recovery_ceiling, ns, key, stage)?;
        }
        let mut event_ids = BTreeSet::new();
        for ev in &events {
            enforce_event_key_budget(recovery_ceiling, ev, stage)?;
            if !event_ids.insert(ev.event_id.clone()) {
                return Err(Error::config_code(stage, "duplicate_embedded_event_id"));
            }
        }
        let repair = if findings.is_empty() {
            StoreRepairReport::clean()
        } else {
            StoreRepairReport {
                checked: true,
                repaired: true,
                findings,
            }
        };
        Ok(Box::new((
            Some(flash),
            CompactStoreRamState {
                json,
                events,
                event_ids,
            },
            repair,
        )))
    }

    fn commit_flash_wal(flash: &CompactFlashPersistence, wal: &EmbeddedRedoWal) -> Result<usize> {
        let frame = encode_wal_frame(wal)?;
        let _guard = flash.root_gate.lock().unwrap_or_else(|e| e.into_inner());
        let wal_rel = flash.check_rel(WAL_LOG_FILE)?;
        flash.io.append_file_durable(wal_rel, &frame, flash.fsync)?;
        let mut stats = flash.wal_stats.lock().unwrap_or_else(|e| e.into_inner());
        stats.0 = stats.0.saturating_add(1);
        stats.1 = stats.1.saturating_add(frame.len());
        Ok(stats.1)
    }

    #[inline(never)]
    pub fn checkpoint_wal_if_needed(&self, force: bool) -> Result<bool> {
        let Some(flash) = &self.core.flash else {
            return Ok(false);
        };
        let state = self.core.state.lock().unwrap_or_else(|e| e.into_inner());
        let _guard = flash.root_gate.lock().unwrap_or_else(|e| e.into_inner());
        let (frames, bytes) = *flash.wal_stats.lock().unwrap_or_else(|e| e.into_inner());
        let should = if force {
            frames > 0 || bytes > 0
        } else {
            frames >= WAL_IDLE_CHECKPOINT_FRAMES || bytes >= WAL_IDLE_CHECKPOINT_BYTES
        };
        if !should {
            return Ok(false);
        }
        flash.write_snapshot_locked(&state.json, &state.events)?;
        Ok(true)
    }

    pub fn with_runtime_event_scope(&self, event_scope: StoreEventScope) -> Self {
        Self {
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
            .refresh(now_secs)
            .map(|r| r.resource_snapshot)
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
        let state = self.core.state.lock().unwrap_or_else(|e| e.into_inner());
        materialize_metric_event_source(&state.events, capacity)
    }

    pub fn read_file_metric_events(
        _root: &Path,
        _capacity: StoreCapacityBudget,
    ) -> Result<StoreMetricEventSourceRead> {
        Err(Error::config_code(
            "runtime_metrics_event_store_root",
            "external_file_metric_store_unsupported_on_esp",
        ))
    }

    pub fn get_raw(&self, namespace: &str, key: &str) -> Option<Box<[u8]>> {
        self.core
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .json
            .get(&(namespace.to_owned(), key.to_owned()))
            .cloned()
    }

    #[inline(never)]
    pub fn get_json_boxed<T: DeserializeOwned>(
        &self,
        namespace: &str,
        key: &str,
    ) -> Result<Option<Box<T>>> {
        let Some(raw) = self.get_raw(namespace, key) else {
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
    ) -> Vec<(String, Box<[u8]>)> {
        let state = self.core.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = Vec::new();
        for ((ns, key), raw) in &state.json {
            if ns == namespace && key.starts_with(prefix) {
                out.push((key.clone(), raw.clone()));
                if out.len() >= limit {
                    break;
                }
            }
        }
        out
    }

    #[inline(never)]
    pub fn list_json_prefix_boxed<T: DeserializeOwned>(
        &self,
        namespace: &str,
        prefix: &str,
        limit: usize,
    ) -> Result<Vec<(String, Box<T>)>> {
        let raws = self.list_raw_prefix(namespace, prefix, limit);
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

    pub fn count_namespace(&self, namespace: &str, prefix: &str) -> usize {
        let state = self.core.state.lock().unwrap_or_else(|e| e.into_inner());
        state
            .json
            .keys()
            .filter(|(ns, key)| ns == namespace && key.starts_with(prefix))
            .count()
    }

    #[inline(never)]
    pub fn state_digest(&self) -> String {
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
        format!("{:x}", hasher.finalize())
    }

    #[inline(never)]
    pub fn put_json_serialized<T: Serialize>(
        namespace: &str,
        key: &str,
        value: &T,
    ) -> Result<EmbeddedRedoRecord> {
        let raw_json = bm_core::compact_runtime::json::to_vec(value)
            .map_err(|e| Error::config("compact_esp_store_encode", e.to_string()))?;
        Ok(EmbeddedRedoRecord::PutJson {
            namespace: namespace.to_owned(),
            key: key.to_owned(),
            raw_json,
        })
    }

    #[inline(never)]
    pub fn commit_records(
        &self,
        transaction_id: &str,
        mut records: Vec<EmbeddedRedoRecord>,
        events: Vec<MemoryStoreEvent>,
    ) -> Result<()> {
        let mut state = self.core.state.lock().unwrap_or_else(|e| e.into_inner());
        let cap = self.core.capacity;
        let mut next_count = state.json.len();
        for rec in &records {
            match rec {
                EmbeddedRedoRecord::PutJson {
                    namespace,
                    key,
                    raw_json,
                } => {
                    enforce_logical_key_budget(cap, namespace, key, "memory_write_transaction")?;
                    if raw_json.len() > cap.snapshot_max_bytes {
                        return Err(store_budget_error("JSON value exceeds snapshot budget"));
                    }
                    if !state.json.contains_key(&(namespace.clone(), key.clone())) {
                        next_count = next_count.saturating_add(1);
                    }
                }
                EmbeddedRedoRecord::DeleteJson { namespace, key } => {
                    if state.json.contains_key(&(namespace.clone(), key.clone())) {
                        next_count = next_count.saturating_sub(1);
                    }
                }
                _ => {}
            }
        }
        if next_count > cap.kv_max_entries {
            return Err(store_budget_error(
                "compact store KV entry ceiling exceeded",
            ));
        }
        let max_ev = cap.event_log_max_items.max(16);
        if !events.is_empty() {
            for ev in &events {
                enforce_event_key_budget(cap, ev, "memory_write_transaction")?;
            }
            records.push(EmbeddedRedoRecord::AppendEvents {
                prefix_len: state.events.len(),
                max_items: max_ev,
                events: events.clone(),
            });
        }
        let mut wal_bytes = 0usize;
        if let Some(flash) = &self.core.flash {
            let wal = EmbeddedRedoWal {
                transaction_id: transaction_id.to_owned(),
                records: records.clone(),
            };
            wal_bytes = Self::commit_flash_wal(flash, &wal)?;
        }
        let st = &mut *state;
        apply_redo_to_ram(&mut st.json, &mut st.events, &records);
        st.event_ids.clear();
        for ev in &st.events {
            st.event_ids.insert(ev.event_id.clone());
        }
        if wal_bytes >= cap.snapshot_max_bytes {
            if let Some(flash) = &self.core.flash {
                let _guard = flash.root_gate.lock().unwrap_or_else(|e| e.into_inner());
                flash.write_snapshot_locked(&st.json, &st.events)?;
            }
        }
        Ok(())
    }

    #[inline(never)]
    pub fn trim_ordinary_events(&self, keep_max: usize) -> Result<usize> {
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
                let ev = state.events.remove(pos);
                state.event_ids.remove(&ev.event_id);
                removed += 1;
            } else {
                break;
            }
        }
        if removed > 0 {
            if let Some(flash) = &self.core.flash {
                let wal = EmbeddedRedoWal {
                    transaction_id: format!("tx-trim-{}", state.events.len()),
                    records: vec![EmbeddedRedoRecord::ReplaceEvents {
                        events: state.events.clone(),
                    }],
                };
                let _ = Self::commit_flash_wal(flash, &wal)?;
            }
        }
        Ok(removed)
    }

    pub fn prepare_procedural_selection_signer(
        &self,
        memory_space_id: &str,
        now_secs: u64,
    ) -> Result<(ProceduralSelectionSigner, String)> {
        let key = authority_key(memory_space_id);
        if let Some(existing) = self.get_json::<ProceduralSelectionAuthority>(SIGNER_NS, &key)? {
            existing.validate(&key)?;
            let inc = existing.incarnation().to_owned();
            return Ok((ProceduralSelectionSigner::from_authority(existing), inc));
        }
        let fresh = ProceduralSelectionAuthority::fresh(memory_space_id, now_secs.max(1))?;
        let inc = fresh.incarnation().to_owned();
        let rec = Self::put_json_serialized(SIGNER_NS, &key, &fresh)?;
        self.commit_records(&format!("tx-signer-{key}"), vec![rec], Vec::new())?;
        Ok((ProceduralSelectionSigner::from_authority(fresh), inc))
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

    pub fn build_mor_record(
        identity: &MemoryMutationOperationIdentity,
        receipt: &MemoryMutationReceipt,
    ) -> Result<EmbeddedRedoRecord> {
        Self::put_json_serialized("mor", &identity.storage_key(), receipt)
    }
}
