//! Compact LittleFS + Binary Redo-WAL Store for `target-esp` (SPEH1 Option A).
//!
//! Persists directly to `wal.t` -> `wal.b` + `Box<[u8]>` compact JSON slices and
//! on-demand blob files without the 23-table desktop audit ledger or fat vtables.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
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
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::store_internal::config::{
    enforce_event_key_budget, enforce_logical_key_budget, open_runtime_budget_authority,
    resolve_store_capacity, store_budget_error, StoreBackendConfig, StoreBackendKind,
    StoreCapacityBudget, StorePathBudget,
};
use crate::store_internal::embedded_wal::{
    write_and_activate_atomic, EmbeddedRedoRecord, EmbeddedRedoWal, COMMITTED_WAL_FILE,
    STAGING_WAL_FILE, WAL_REPAIR_STAGE,
};
use crate::store_internal::error::{StoreOpenReport, StoreRepairReport};
use crate::store_internal::event::{MemoryStoreEvent, MemoryStoreEventKind, StoreEventScope};
use crate::store_internal::manifest::{
    materialize_metric_event_source, StoreMetricEventSourceRead, StoreSchemaManifest,
    STORE_SCHEMA_ID, STORE_SCHEMA_VERSION,
};
use crate::store_internal::procedural_selection::{
    authority_key, ProceduralSelectionAuthority, ProceduralSelectionSigner, NAMESPACE as SIGNER_NS,
};

const MANIFEST_FILE: &str = "mf.j";
const MANIFEST_STAGING_FILE: &str = "mf.t";
const EVENTS_FILE: &str = "ev.jl";
const EVENTS_STAGING_FILE: &str = "ev.t";
const JSON_LANE_DIR: &str = "j";
const PHYSICAL_DIGEST_HEX_CHARS: usize = 20;

static COMPACT_ROOT_GATES: OnceLock<Mutex<BTreeMap<PathBuf, Weak<Mutex<()>>>>> = OnceLock::new();

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawJsonEnvelope {
    n: String,
    k: String,
    v: serde_json::Value,
}

#[derive(Default)]
struct CompactStoreRamState {
    json: BTreeMap<(String, String), Box<[u8]>>,
    events: Vec<MemoryStoreEvent>,
    event_ids: BTreeSet<String>,
}

struct CompactFlashPersistence {
    root: PathBuf,
    root_gate: Arc<Mutex<()>>,
    persisted_event_count: Mutex<usize>,
    fsync: bool,
    recovery_ceiling: StoreCapacityBudget,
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

fn address_digest_hex(namespace: &str, key: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"json\0");
    hasher.update(namespace.as_bytes());
    hasher.update(b"\0");
    hasher.update(key.as_bytes());
    let full = format!("{:x}", hasher.finalize());
    full[..PHYSICAL_DIGEST_HEX_CHARS].to_string()
}

fn validate_rel_path(rel: &str, budget: StorePathBudget) -> Result<()> {
    if rel.len() > budget.max_relative_path_bytes {
        return Err(store_budget_error("embedded relative path exceeds budget"));
    }
    for seg in rel.split('/') {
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

fn read_bounded(path: &Path, max_bytes: usize, stage: &'static str) -> Result<Option<Vec<u8>>> {
    let mut file = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(Error::io(stage, e)),
    };
    let mut out = Vec::new();
    let mut chunk = [0u8; 512];
    loop {
        let n = file.read(&mut chunk).map_err(|e| Error::io(stage, e))?;
        if n == 0 {
            break;
        }
        out.extend_from_slice(&chunk[..n]);
        if out.len() > max_bytes {
            return Err(store_budget_error("embedded file exceeds max byte ceiling"));
        }
    }
    Ok(Some(out))
}

fn remove_if_present(path: &Path, stage: &'static str) -> Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(Error::io(stage, e)),
    }
}

fn write_durable(path: &Path, data: &[u8], fsync: bool, stage: &'static str) -> Result<()> {
    let mut file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(path)
        .map_err(|e| Error::io(stage, e))?;
    file.write_all(data).map_err(|e| Error::io(stage, e))?;
    if fsync {
        file.sync_all().map_err(|e| Error::io(stage, e))?;
    }
    Ok(())
}

impl CompactFlashPersistence {
    fn rel_path(&self, rel: &str) -> Result<PathBuf> {
        validate_rel_path(rel, self.path_budget)?;
        Ok(self.root.join(rel))
    }

    fn json_path(&self, ns: &str, key: &str) -> Result<PathBuf> {
        let digest = address_digest_hex(ns, key);
        self.rel_path(&format!("{JSON_LANE_DIR}/{digest}.j"))
    }

    fn write_json_raw(
        &self,
        ns: &str,
        key: &str,
        raw: Option<&[u8]>,
        stage: &'static str,
    ) -> Result<()> {
        let path = self.json_path(ns, key)?;
        match raw {
            Some(val) => {
                let mut env = Vec::with_capacity(24 + ns.len() + key.len() + val.len());
                env.extend_from_slice(b"{\"n\":");
                env.extend_from_slice(
                    &bm_core::compact_runtime::json::to_vec(ns)
                        .map_err(|e| Error::config(stage, e.to_string()))?,
                );
                env.extend_from_slice(b",\"k\":");
                env.extend_from_slice(
                    &bm_core::compact_runtime::json::to_vec(key)
                        .map_err(|e| Error::config(stage, e.to_string()))?,
                );
                env.extend_from_slice(b",\"v\":");
                env.extend_from_slice(val);
                env.push(b'}');
                write_durable(&path, &env, self.fsync, stage)
            }
            None => remove_if_present(&path, stage),
        }
    }

    fn rewrite_events(&self, events: &[MemoryStoreEvent], stage: &'static str) -> Result<()> {
        let path = self.rel_path(EVENTS_FILE)?;
        let staging = self.rel_path(EVENTS_STAGING_FILE)?;
        if events.is_empty() {
            remove_if_present(&staging, stage)?;
            return remove_if_present(&path, stage);
        }
        let mut buf = Vec::new();
        for ev in events {
            let line = bm_core::compact_runtime::json::to_vec(ev)
                .map_err(|e| Error::config(stage, e.to_string()))?;
            buf.extend_from_slice(&line);
            buf.push(b'\n');
        }
        write_and_activate_atomic(&staging, &path, &buf, self.fsync, stage)
    }

    fn append_events_lines(&self, events: &[MemoryStoreEvent], stage: &'static str) -> Result<()> {
        if events.is_empty() {
            return Ok(());
        }
        let path = self.rel_path(EVENTS_FILE)?;
        let mut buf = Vec::new();
        for ev in events {
            let line = bm_core::compact_runtime::json::to_vec(ev)
                .map_err(|e| Error::config(stage, e.to_string()))?;
            buf.extend_from_slice(&line);
            buf.push(b'\n');
        }
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(|e| Error::io(stage, e))?;
        file.write_all(&buf).map_err(|e| Error::io(stage, e))?;
        if self.fsync {
            file.sync_all().map_err(|e| Error::io(stage, e))?;
        }
        Ok(())
    }

    fn read_events_file(&self, stage: &'static str) -> Result<Vec<MemoryStoreEvent>> {
        let path = self.rel_path(EVENTS_FILE)?;
        let file = match File::open(&path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(Error::io(stage, e)),
        };
        let mut reader = BufReader::new(file);
        let mut line = String::new();
        let mut out = Vec::new();
        let mut seen = BTreeSet::new();
        loop {
            line.clear();
            let n = reader
                .read_line(&mut line)
                .map_err(|e| Error::io(stage, e))?;
            if n == 0 {
                break;
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let ev: MemoryStoreEvent = bm_core::compact_runtime::json::from_str(trimmed)
                .map_err(|e| Error::config(stage, e.to_string()))?;
            enforce_event_key_budget(self.recovery_ceiling, &ev, stage)?;
            if !seen.insert(ev.event_id.clone()) {
                return Err(Error::config_code(stage, "duplicate_embedded_event_id"));
            }
            out.push(ev);
        }
        Ok(out)
    }

    fn apply_redo(
        &self,
        records: &[EmbeddedRedoRecord],
        is_recovery: bool,
        stage: &'static str,
    ) -> Result<()> {
        for rec in records {
            match rec {
                EmbeddedRedoRecord::PutJson {
                    namespace,
                    key,
                    raw_json,
                } => {
                    self.write_json_raw(namespace, key, Some(raw_json), stage)?;
                }
                EmbeddedRedoRecord::DeleteJson { namespace, key } => {
                    self.write_json_raw(namespace, key, None, stage)?;
                }
                EmbeddedRedoRecord::AppendEvents {
                    prefix_len,
                    max_items,
                    events,
                } => {
                    let mut cnt = self
                        .persisted_event_count
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    let next_len = prefix_len.saturating_add(events.len());
                    if !is_recovery && *cnt == *prefix_len && next_len <= *max_items {
                        self.append_events_lines(events, stage)?;
                        *cnt = next_len;
                    } else {
                        let mut cur = self.read_events_file(stage)?;
                        cur.truncate(*prefix_len);
                        cur.extend(events.iter().cloned());
                        while cur.len() > *max_items && *max_items > 0 {
                            cur.remove(0);
                        }
                        self.rewrite_events(&cur, stage)?;
                        *cnt = cur.len();
                    }
                }
                EmbeddedRedoRecord::ReplaceEvents { events } => {
                    let mut cnt = self
                        .persisted_event_count
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    self.rewrite_events(events, stage)?;
                    *cnt = events.len();
                }
                EmbeddedRedoRecord::PutBlob { .. } | EmbeddedRedoRecord::DeleteBlob { .. } => {}
            }
        }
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
            Self::commit_flash_wal(f, &wal)?;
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
        fs::create_dir_all(&root).map_err(|e| Error::io(stage, e))?;
        let gate = acquire_gate(&root)?;
        let recovery_ceiling = recovery_ceiling_for(config.profile(), capacity);
        let flash = CompactFlashPersistence {
            root,
            root_gate: Arc::clone(&gate),
            persisted_event_count: Mutex::new(0),
            fsync: config.fsync(),
            recovery_ceiling,
            path_budget: config.path_budget(),
        };
        let _guard = gate.lock().unwrap_or_else(|e| e.into_inner());
        remove_if_present(&flash.rel_path(MANIFEST_STAGING_FILE)?, stage)?;
        remove_if_present(&flash.rel_path(EVENTS_STAGING_FILE)?, stage)?;
        fs::create_dir_all(flash.rel_path(JSON_LANE_DIR)?).map_err(|e| Error::io(stage, e))?;

        let mf_path = flash.rel_path(MANIFEST_FILE)?;
        let mut findings = Vec::new();
        if let Some(mf_bytes) = read_bounded(&mf_path, 16 * 1024, "embedded_store_manifest")? {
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
            let staging_wal = flash.rel_path(STAGING_WAL_FILE)?;
            if staging_wal.exists() {
                remove_if_present(&staging_wal, stage)?;
                findings.push("discarded_incomplete_staging_wal".to_string());
            }
            let committed_wal = flash.rel_path(COMMITTED_WAL_FILE)?;
            let max_wal = recovery_ceiling.import_max_bytes.max(64 * 1024);
            if let Some(raw_wal) = read_bounded(&committed_wal, max_wal, WAL_REPAIR_STAGE)? {
                let decoded = EmbeddedRedoWal::decode(&raw_wal)?;
                flash.apply_redo(&decoded.records, true, WAL_REPAIR_STAGE)?;
                remove_if_present(&committed_wal, WAL_REPAIR_STAGE)?;
                findings.push("replayed_committed_redo_wal".to_string());
            }
            mf.last_opened_at_unix_secs = now_secs;
            let encoded_mf = bm_core::compact_runtime::json::to_vec(&mf)
                .map_err(|e| Error::config("embedded_store_manifest", e.to_string()))?;
            write_and_activate_atomic(
                &flash.rel_path(MANIFEST_STAGING_FILE)?,
                &mf_path,
                &encoded_mf,
                flash.fsync,
                "embedded_store_manifest",
            )?;
        } else {
            let mf = StoreSchemaManifest::new(config.backend(), config.profile(), now_secs);
            let encoded_mf = bm_core::compact_runtime::json::to_vec(&mf)
                .map_err(|e| Error::config("embedded_store_manifest", e.to_string()))?;
            write_and_activate_atomic(
                &flash.rel_path(MANIFEST_STAGING_FILE)?,
                &mf_path,
                &encoded_mf,
                flash.fsync,
                "embedded_store_manifest",
            )?;
        }

        let mut json = BTreeMap::new();
        let max_json = recovery_ceiling.snapshot_max_bytes.max(64 * 1024);
        for entry in
            fs::read_dir(flash.rel_path(JSON_LANE_DIR)?).map_err(|e| Error::io(stage, e))?
        {
            let entry = entry.map_err(|e| Error::io(stage, e))?;
            let path = entry.path();
            let Some(bytes) = read_bounded(&path, max_json, stage)? else {
                continue;
            };
            let env: RawJsonEnvelope = bm_core::compact_runtime::json::from_slice(&bytes)
                .map_err(|e| Error::config(stage, e.to_string()))?;
            if flash.json_path(&env.n, &env.k)? != path {
                return Err(Error::config_code(stage, "embedded_json_digest_mismatch"));
            }
            enforce_logical_key_budget(recovery_ceiling, &env.n, &env.k, stage)?;
            let raw_val = bm_core::compact_runtime::json::value_to_vec(&env.v)
                .map_err(|e| Error::config(stage, e.to_string()))?
                .into_boxed_slice();
            json.insert((env.n, env.k), raw_val);
        }
        let events = flash.read_events_file(stage)?;
        *flash
            .persisted_event_count
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = events.len();
        let mut event_ids = BTreeSet::new();
        for ev in &events {
            event_ids.insert(ev.event_id.clone());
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

    fn commit_flash_wal(flash: &CompactFlashPersistence, wal: &EmbeddedRedoWal) -> Result<()> {
        let _guard = flash.root_gate.lock().unwrap_or_else(|e| e.into_inner());
        let staging = flash.rel_path(STAGING_WAL_FILE)?;
        let committed = flash.rel_path(COMMITTED_WAL_FILE)?;
        let encoded = wal.encode()?;
        write_and_activate_atomic(
            &staging,
            &committed,
            &encoded,
            flash.fsync,
            "memory_write_transaction",
        )?;
        flash.apply_redo(&wal.records, false, "memory_write_transaction")?;
        remove_if_present(&committed, "memory_write_transaction")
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
        if let Some(flash) = &self.core.flash {
            let wal = EmbeddedRedoWal {
                transaction_id: transaction_id.to_owned(),
                records: records.clone(),
            };
            Self::commit_flash_wal(flash, &wal)?;
        }
        for rec in records {
            match rec {
                EmbeddedRedoRecord::PutJson {
                    namespace,
                    key,
                    raw_json,
                } => {
                    state
                        .json
                        .insert((namespace, key), raw_json.into_boxed_slice());
                }
                EmbeddedRedoRecord::DeleteJson { namespace, key } => {
                    state.json.remove(&(namespace, key));
                }
                EmbeddedRedoRecord::AppendEvents {
                    max_items, events, ..
                } => {
                    for ev in events {
                        state.event_ids.insert(ev.event_id.clone());
                        state.events.push(ev);
                    }
                    while state.events.len() > max_items && max_items > 0 {
                        let old = state.events.remove(0);
                        state.event_ids.remove(&old.event_id);
                    }
                }
                _ => {}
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
                Self::commit_flash_wal(flash, &wal)?;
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
