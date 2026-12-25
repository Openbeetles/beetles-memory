mod commit;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc, Mutex, OnceLock, Weak,
};

use bm_core::{Error, Result};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::{
    enforce_event_key_budget, enforce_logical_key_budget, store_budget_error,
    store_internal::embedded_vfs::normalize_vfs_path,
    store_internal::embedded_wal::{EmbeddedRedoRecord, EmbeddedRedoWal, WAL_REPAIR_STAGE},
    store_internal::error::lock_mutex,
    store_internal::platform::StoreOpenPreflight,
    store_internal::schema::{
        admit_store_json_document, classify_store_blob_address, StoreAddressAdmission,
    },
    store_internal::snapshot::StoreSnapshotBlob,
    store_internal::storage_io::EmbeddedStorageIo,
    store_internal::wal_log::{
        apply_redo_to_ram, decode_compact_snapshot, decode_wal_stream, encode_compact_snapshot,
        encode_wal_frame, LiveBlobMap, SNAPSHOT_FILE, SNAPSHOT_STAGING_FILE,
        WAL_IDLE_CHECKPOINT_BYTES, WAL_IDLE_CHECKPOINT_FRAMES, WAL_LOG_FILE,
    },
    MemoryStoreEvent, MemoryStoreEventKind, StoreBackendConfig, StoreCapacityBudget,
    StorePathBudget, StoreRepairReport, StoreSchemaManifest, StoreSnapshot, StoreSnapshotJsonDoc,
    STORE_SCHEMA_ID, STORE_SCHEMA_VERSION,
};

const MANIFEST_FILE: &str = "mf.j";
const MANIFEST_STAGING_FILE: &str = "mf.t";
const BLOB_LANE_DIR: &str = "b";
const BLOB_STAGING_FILE: &str = "b/t.b";
const PHYSICAL_DIGEST_HEX_CHARS: usize = 20;
const BLOB_RECORD_MAGIC: &[u8; 5] = b"BMBL\x01";

static EMBEDDED_ROOT_GATES: OnceLock<Mutex<BTreeMap<PathBuf, Weak<Mutex<u64>>>>> = OnceLock::new();

type Checkpoint<'a> = (
    &'a BTreeMap<(String, String), Box<[u8]>>,
    &'a [MemoryStoreEvent],
);

pub(crate) struct EmbeddedFlashLoadedState {
    pub json: BTreeMap<(String, String), Box<[u8]>>,
    pub blob_lengths: BTreeMap<(String, String), usize>,
    pub events: Vec<MemoryStoreEvent>,
    pub event_ids: BTreeSet<String>,
}

pub(crate) struct EmbeddedFlashStore {
    io: Arc<dyn EmbeddedStorageIo + Send + Sync>,
    root_gate: Arc<Mutex<u64>>,
    generation: AtomicU64,
    snapshot_epoch: AtomicU64,
    live_blobs: Mutex<LiveBlobMap>,
    pending_blob_redo: Mutex<Vec<EmbeddedRedoRecord>>,
    wal_stats: Mutex<(usize, usize)>,
    fsync: bool,
    capacity: StoreCapacityBudget,
    recovery_ceiling: StoreCapacityBudget,
    path_budget: StorePathBudget,
}

fn max_capacity(a: StoreCapacityBudget, b: StoreCapacityBudget) -> StoreCapacityBudget {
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

fn profile_recovery_ceiling(
    profile: bm_core::feature_gate::ProfileId,
    active: StoreCapacityBudget,
) -> StoreCapacityBudget {
    let base = match profile {
        bm_core::feature_gate::ProfileId::EspEmbeddedSdk => StoreCapacityBudget::embedded_sdk(),
        bm_core::feature_gate::ProfileId::EspStandaloneMemory => {
            StoreCapacityBudget::embedded_standalone()
        }
        _ => StoreCapacityBudget::full(),
    };
    max_capacity(base, active)
}

fn acquire_root_gate(root: &Path) -> Result<Arc<Mutex<u64>>> {
    let registry = EMBEDDED_ROOT_GATES.get_or_init(|| Mutex::new(BTreeMap::new()));
    let mut map = registry
        .lock()
        .map_err(|_| Error::config("embedded_store_open", "embedded root registry poisoned"))?;
    map.retain(|_, weak| weak.strong_count() > 0);
    if let Some(existing) = map.get(root).and_then(Weak::upgrade) {
        return Ok(existing);
    }
    let gate = Arc::new(Mutex::new(0));
    map.insert(root.to_path_buf(), Arc::downgrade(&gate));
    Ok(gate)
}

fn blob_content_digest_hex(namespace: &str, key: &str, value: &[u8]) -> String {
    let content_sha256: [u8; 32] = Sha256::digest(value).into();
    let mut hasher = Sha256::new();
    hasher.update(b"blob_v2\0");
    hasher.update(namespace.as_bytes());
    hasher.update(b"\0");
    hasher.update(key.as_bytes());
    hasher.update(b"\0");
    hasher.update(content_sha256);
    let digest: [u8; 32] = hasher.finalize().into();
    bm_core::compact_runtime::digest::encode_hex_prefix(&digest, PHYSICAL_DIGEST_HEX_CHARS / 2)
}

fn validate_rel_path_budget(rel: &str, budget: StorePathBudget) -> Result<()> {
    if rel.len() > budget.max_relative_path_bytes {
        return Err(store_budget_error(format!(
            "embedded relative path {rel} exceeds {}",
            budget.max_relative_path_bytes
        )));
    }
    for segment in rel.split('/').filter(|s| !s.is_empty()) {
        if segment.contains('.') {
            if segment.len() > budget.max_file_name_bytes {
                return Err(store_budget_error(format!(
                    "embedded file name {segment} exceeds {}",
                    budget.max_file_name_bytes
                )));
            }
        } else if segment.len() > budget.max_directory_name_bytes {
            return Err(store_budget_error(format!(
                "embedded directory name {segment} exceeds {}",
                budget.max_directory_name_bytes
            )));
        }
    }
    Ok(())
}

fn encode_blob_envelope(namespace: &str, key: &str, value: &[u8]) -> Result<Vec<u8>> {
    let ns_len = u16::try_from(namespace.len())
        .map_err(|_| store_budget_error("embedded blob namespace exceeds u16"))?;
    let key_len = u16::try_from(key.len())
        .map_err(|_| store_budget_error("embedded blob key exceeds u16"))?;
    let val_len = u32::try_from(value.len())
        .map_err(|_| store_budget_error("embedded blob value exceeds u32"))?;
    let mut out = Vec::with_capacity(13 + namespace.len() + key.len() + value.len());
    out.extend_from_slice(BLOB_RECORD_MAGIC);
    out.extend_from_slice(&ns_len.to_be_bytes());
    out.extend_from_slice(&key_len.to_be_bytes());
    out.extend_from_slice(&val_len.to_be_bytes());
    out.extend_from_slice(namespace.as_bytes());
    out.extend_from_slice(key.as_bytes());
    out.extend_from_slice(value);
    Ok(out)
}

fn decode_blob_envelope(raw: &[u8], stage: &'static str) -> Result<(String, String, Vec<u8>)> {
    if raw.len() < 13 || &raw[..5] != BLOB_RECORD_MAGIC {
        return Err(Error::config(stage, "invalid embedded blob envelope magic"));
    }
    let ns_len = u16::from_be_bytes([raw[5], raw[6]]) as usize;
    let key_len = u16::from_be_bytes([raw[7], raw[8]]) as usize;
    let val_len = u32::from_be_bytes([raw[9], raw[10], raw[11], raw[12]]) as usize;
    let expected_total = 13usize
        .checked_add(ns_len)
        .and_then(|acc| acc.checked_add(key_len))
        .and_then(|acc| acc.checked_add(val_len))
        .ok_or_else(|| Error::config(stage, "embedded blob envelope length overflow"))?;
    if raw.len() != expected_total {
        return Err(Error::config(
            stage,
            "embedded blob envelope byte length mismatch",
        ));
    }
    let ns_end = 13 + ns_len;
    let key_end = ns_end + key_len;
    let namespace = std::str::from_utf8(&raw[13..ns_end])
        .map_err(|error| Error::config(stage, error.to_string()))?
        .to_string();
    let key = std::str::from_utf8(&raw[ns_end..key_end])
        .map_err(|error| Error::config(stage, error.to_string()))?
        .to_string();
    Ok((namespace, key, raw[key_end..].to_vec()))
}

impl EmbeddedFlashStore {
    fn check_rel<'a>(&self, rel: &'a str) -> Result<&'a str> {
        validate_rel_path_budget(rel, self.path_budget)?;
        Ok(rel)
    }

    fn blob_rel_for_content(&self, namespace: &str, key: &str, value: &[u8]) -> Result<String> {
        let digest = blob_content_digest_hex(namespace, key, value);
        let rel = format!("{BLOB_LANE_DIR}/{digest}.b");
        validate_rel_path_budget(&rel, self.path_budget)?;
        Ok(rel)
    }

    fn max_blob_record_bytes(&self, ceiling: StoreCapacityBudget) -> usize {
        ceiling
            .blob_max_bytes
            .saturating_add(ceiling.logical_namespace_max_bytes)
            .saturating_add(ceiling.logical_key_max_bytes)
            .saturating_add(64)
    }

    fn verify_blob_path_free_or_identical_locked(
        &self,
        rel: &str,
        namespace: &str,
        key: &str,
        value: &[u8],
        allow_torn_overwrite: bool,
        stage: &'static str,
    ) -> Result<bool> {
        let max_bytes = self.max_blob_record_bytes(self.recovery_ceiling);
        if let Some(existing) = self.io.read_file_optional(rel, max_bytes)? {
            match decode_blob_envelope(&existing, stage) {
                Ok((existing_ns, existing_key, existing_val)) => {
                    if existing_ns != namespace
                        || existing_key != key
                        || existing_val.as_slice() != value
                    {
                        return Err(Error::conflict(
                            "embedded_store_address_collision",
                            format!("embedded blob digest collision for {namespace}/{key}"),
                        ));
                    }
                    return Ok(true);
                }
                Err(_) if allow_torn_overwrite => {}
                Err(error) => {
                    let is_live_rel =
                        lock_mutex(&self.live_blobs, stage, "embedded_live_blobs_poisoned")?
                            .values()
                            .any(|(live_rel, _)| live_rel == rel);
                    if is_live_rel {
                        return Err(error);
                    }
                }
            }
        }
        Ok(false)
    }

    fn write_blob_entry_locked(
        &self,
        namespace: &str,
        key: &str,
        value: &[u8],
        allow_torn_overwrite: bool,
        stage: &'static str,
    ) -> Result<String> {
        let rel = self.blob_rel_for_content(namespace, key, value)?;
        if !self.verify_blob_path_free_or_identical_locked(
            &rel,
            namespace,
            key,
            value,
            allow_torn_overwrite,
            stage,
        )? {
            let raw = encode_blob_envelope(namespace, key, value)?;
            let stg = self.check_rel(BLOB_STAGING_FILE)?;
            self.io.write_file_atomic(stg, &rel, &raw, self.fsync)?;
        }
        Ok(rel)
    }

    pub(crate) fn read_blob_entry(
        &self,
        namespace: &str,
        key: &str,
        stage: &'static str,
    ) -> Result<Option<Vec<u8>>> {
        let _guard = lock_mutex(&self.root_gate, stage, "embedded_root_gate_poisoned")?;
        self.require_current(*_guard)?;
        {
            let pending = lock_mutex(
                &self.pending_blob_redo,
                stage,
                "embedded_pending_blob_redo_poisoned",
            )?;
            for rec in pending.iter().rev() {
                match rec {
                    EmbeddedRedoRecord::PutBlob {
                        namespace: n,
                        key: k,
                        bytes,
                    } if n == namespace && k == key => return Ok(Some(bytes.clone())),
                    EmbeddedRedoRecord::DeleteBlob {
                        namespace: n,
                        key: k,
                    } if n == namespace && k == key => return Ok(None),
                    _ => {}
                }
            }
        }
        let target = {
            let live = lock_mutex(&self.live_blobs, stage, "embedded_live_blobs_poisoned")?;
            live.get(&(namespace.to_owned(), key.to_owned())).cloned()
        };
        let Some((rel, expected_len)) = target else {
            return Ok(None);
        };
        let bytes =
            self.read_blob_at_rel_locked(&rel, namespace, key, expected_len, self.capacity, stage)?;
        Ok(Some(bytes))
    }

    fn read_blob_at_rel_locked(
        &self,
        rel: &str,
        namespace: &str,
        key: &str,
        expected_len: usize,
        ceiling: StoreCapacityBudget,
        stage: &'static str,
    ) -> Result<Vec<u8>> {
        validate_rel_path_budget(rel, self.path_budget)?;
        let max_bytes = self.max_blob_record_bytes(ceiling);
        let Some(raw) = self.io.read_file_optional(rel, max_bytes)? else {
            return Err(Error::config_code(stage, "missing_embedded_blob_file"));
        };
        let (existing_ns, existing_key, val) = decode_blob_envelope(&raw, stage)?;
        if existing_ns != namespace || existing_key != key {
            return Err(Error::conflict(
                "embedded_store_address_collision",
                format!("embedded blob digest collision for {namespace}/{key}"),
            ));
        }
        if val.len() != expected_len || self.blob_rel_for_content(namespace, key, &val)? != rel {
            return Err(Error::config_code(stage, "embedded_blob_digest_mismatch"));
        }
        Ok(val)
    }

    fn write_snapshot_locked(
        &self,
        guard: &mut u64,
        json: &BTreeMap<(String, String), Box<[u8]>>,
        live_blobs: &LiveBlobMap,
        events: &[MemoryStoreEvent],
    ) -> Result<()> {
        let next_epoch = self
            .snapshot_epoch
            .load(Ordering::Relaxed)
            .checked_add(1)
            .ok_or_else(|| Error::config_code("embedded_store_sync", "snapshot_epoch_overflow"))?;
        let snap_bytes = encode_compact_snapshot(next_epoch, json, live_blobs, events)?;
        let stg = self.check_rel(SNAPSHOT_STAGING_FILE)?;
        let dst = self.check_rel(SNAPSHOT_FILE)?;
        let wal = self.check_rel(WAL_LOG_FILE)?;
        self.io
            .write_file_atomic(stg, dst, &snap_bytes, self.fsync)?;
        // Invalidate stale generation and advance epoch immediately once `snap.b` is atomically switched.
        *guard += 1;
        self.snapshot_epoch.store(next_epoch, Ordering::Relaxed);
        // Only publish the new generation to this handle after WAL removal succeeds.
        self.io.remove_file_if_present(wal)?;
        *lock_mutex(
            &self.wal_stats,
            "embedded_store_sync",
            "embedded_wal_stats_poisoned",
        )? = (0, 0);
        self.generation.store(*guard, Ordering::Relaxed);
        Ok(())
    }
}

impl EmbeddedFlashStore {
    #[cfg(feature = "nonproduction-replay-harness")]
    pub(crate) fn write_blob_direct(
        &self,
        namespace: &str,
        key: &str,
        value: Option<&[u8]>,
    ) -> Result<()> {
        let record = match value {
            Some(bytes) => EmbeddedRedoRecord::PutBlob {
                namespace: namespace.to_owned(),
                key: key.to_owned(),
                bytes: bytes.to_vec(),
            },
            None => EmbeddedRedoRecord::DeleteBlob {
                namespace: namespace.to_owned(),
                key: key.to_owned(),
            },
        };
        let wal = EmbeddedRedoWal {
            transaction_id: format!("direct-blob:{namespace}:{key}"),
            records: vec![record],
        };
        self.commit_redo_wal(&wal)
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    pub(crate) fn write_json_direct(
        &self,
        namespace: &str,
        key: &str,
        raw_json: Option<&[u8]>,
    ) -> Result<()> {
        let record = match raw_json {
            Some(raw) => EmbeddedRedoRecord::PutJson {
                namespace: namespace.to_owned(),
                key: key.to_owned(),
                raw_json: raw.to_vec(),
            },
            None => EmbeddedRedoRecord::DeleteJson {
                namespace: namespace.to_owned(),
                key: key.to_owned(),
            },
        };
        let wal = EmbeddedRedoWal {
            transaction_id: format!("direct-json:{namespace}:{key}"),
            records: vec![record],
        };
        self.commit_redo_wal(&wal)
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    pub(crate) fn rewrite_events_durable(&self, events: &[MemoryStoreEvent]) -> Result<()> {
        let wal = EmbeddedRedoWal {
            transaction_id: format!("rewrite-events:{}", events.len()),
            records: vec![EmbeddedRedoRecord::ReplaceEvents {
                events: events.to_vec(),
            }],
        };
        self.commit_redo_wal(&wal)
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    pub(crate) fn replace_all_direct(
        &self,
        json: &BTreeMap<(String, String), Box<[u8]>>,
        retained_blobs: &BTreeMap<(String, String), Vec<u8>>,
        events: &[MemoryStoreEvent],
    ) -> Result<()> {
        let mut guard = lock_mutex(
            &self.root_gate,
            "embedded_store_sync",
            "embedded_root_gate_poisoned",
        )?;
        self.require_current(*guard)?;
        self.flush_pending_blobs_locked()?;

        let mut new_live_blobs: LiveBlobMap = BTreeMap::new();
        let mut planned_by_rel: BTreeMap<String, (&str, &str, &[u8])> = BTreeMap::new();
        let mut encoded_blobs: Vec<(String, Vec<u8>)> = Vec::new();
        for ((ns, key), val) in retained_blobs {
            let rel = self.blob_rel_for_content(ns, key, val)?;
            if let Some((prev_ns, prev_key, prev_val)) = planned_by_rel.get(&rel) {
                if *prev_ns != ns.as_str()
                    || *prev_key != key.as_str()
                    || *prev_val != val.as_slice()
                {
                    return Err(Error::conflict(
                        "embedded_store_address_collision",
                        format!("embedded blob digest collision for {ns}/{key}"),
                    ));
                }
            } else {
                let already_on_disk = self.verify_blob_path_free_or_identical_locked(
                    &rel,
                    ns,
                    key,
                    val,
                    false,
                    "embedded_store_sync",
                )?;
                if !already_on_disk {
                    encoded_blobs.push((rel.clone(), encode_blob_envelope(ns, key, val)?));
                }
                planned_by_rel.insert(rel.clone(), (ns.as_str(), key.as_str(), val.as_slice()));
            }
            new_live_blobs.insert((ns.clone(), key.clone()), (rel, val.len()));
        }
        let next_epoch = self
            .snapshot_epoch
            .load(Ordering::Relaxed)
            .checked_add(1)
            .ok_or_else(|| Error::config_code("embedded_store_sync", "snapshot_epoch_overflow"))?;
        // Pre-validate snapshot encoding before touching any blob files on disk.
        let _ = encode_compact_snapshot(next_epoch, json, &new_live_blobs, events)?;

        let blob_stg = self.check_rel(BLOB_STAGING_FILE)?;
        for (rel, raw) in &encoded_blobs {
            self.io.write_file_atomic(blob_stg, rel, raw, self.fsync)?;
        }
        self.write_snapshot_locked(&mut guard, json, &new_live_blobs, events)?;

        let new_rels: BTreeSet<String> = new_live_blobs
            .values()
            .map(|(rel, _)| rel.clone())
            .collect();
        let old_blobs = std::mem::replace(
            &mut *lock_mutex(
                &self.live_blobs,
                "embedded_store_sync",
                "embedded_live_blobs_poisoned",
            )?,
            new_live_blobs,
        );
        for (old_rel, _) in old_blobs.into_values() {
            if !new_rels.contains(&old_rel) {
                let _ = self.io.remove_file_if_present(&old_rel);
            }
        }
        Ok(())
    }

    pub(crate) fn open(
        config: &StoreBackendConfig,
        capacity: StoreCapacityBudget,
        open_preflight: Option<&StoreOpenPreflight>,
        now_secs: u64,
    ) -> Result<(
        Self,
        EmbeddedFlashLoadedState,
        StoreRepairReport,
        StoreSchemaManifest,
    )> {
        let raw_root = config
            .data_path
            .as_deref()
            .ok_or_else(|| Error::config("embedded_store_open", "embedded store root required"))?;
        let root = normalize_vfs_path(raw_root);
        let io = config.resolve_embedded_storage_io(&root);
        io.ensure_dir("")?;
        let root_gate = acquire_root_gate(&root)?;
        let gate_ref = Arc::clone(&root_gate);
        let recovery_ceiling = profile_recovery_ceiling(config.profile, capacity);
        let store = Self {
            io,
            root_gate,
            generation: AtomicU64::new(0),
            snapshot_epoch: AtomicU64::new(0),
            live_blobs: Mutex::new(BTreeMap::new()),
            pending_blob_redo: Mutex::new(Vec::new()),
            wal_stats: Mutex::new((0, 0)),
            fsync: config.fsync,
            capacity,
            recovery_ceiling,
            path_budget: config.path_budget,
        };
        let mut guard = lock_mutex(
            &gate_ref,
            "embedded_store_open",
            "embedded_root_gate_poisoned",
        )?;
        store.generation.store(*guard, Ordering::Relaxed);
        let mf_stg = store.check_rel(MANIFEST_STAGING_FILE)?;
        let mf_rel = store.check_rel(MANIFEST_FILE)?;

        let existing_manifest = store.read_existing_manifest(config)?;
        if existing_manifest.is_none() {
            store.ensure_empty_without_manifest()?;
        }
        // Preserve all files until the existing format or empty target has been admitted.
        store.io.remove_file_if_present(mf_stg)?;
        if existing_manifest.is_none() {
            let manifest = StoreSchemaManifest::new(config.backend, config.profile, now_secs);
            if let Some(preflight) = open_preflight {
                let empty =
                    StoreSnapshot::new(manifest.clone(), Vec::new(), Vec::new(), Vec::new());
                preflight.admit_snapshot(&empty, "embedded_store_open_preflight")?;
            }
            let bytes = bm_core::compact_runtime::json::to_vec(&manifest)
                .map_err(|e| Error::config("embedded_store_manifest", e.to_string()))?;
            store
                .io
                .write_file_atomic(mf_stg, mf_rel, &bytes, store.fsync)?;
            let loaded = EmbeddedFlashLoadedState {
                json: BTreeMap::new(),
                blob_lengths: BTreeMap::new(),
                events: Vec::new(),
                event_ids: BTreeSet::new(),
            };
            return Ok((store, loaded, StoreRepairReport::clean(), manifest));
        }

        let mut manifest = existing_manifest.expect("checked Some");
        let (loaded, repair) = store.recover_and_load(&mut guard, &manifest, open_preflight)?;
        manifest.last_opened_at_unix_secs = now_secs;
        let manifest_bytes = bm_core::compact_runtime::json::to_vec(&manifest)
            .map_err(|e| Error::config("embedded_store_manifest", e.to_string()))?;
        store
            .io
            .write_file_atomic(mf_stg, mf_rel, &manifest_bytes, store.fsync)?;
        Ok((store, loaded, repair, manifest))
    }

    fn ensure_empty_without_manifest(&self) -> Result<()> {
        let snap_rel = self.check_rel(SNAPSHOT_FILE)?;
        let wal_rel = self.check_rel(WAL_LOG_FILE)?;
        let has_files = self.io.file_exists(snap_rel)?
            || self.io.file_exists(wal_rel)?
            || !self.io.list_files_optional(BLOB_LANE_DIR)?.is_empty();
        if has_files {
            return Err(Error::config(
                "embedded_store_manifest",
                "manifest is missing for a non-empty embedded store",
            ));
        }
        Ok(())
    }
}

impl EmbeddedFlashStore {
    fn read_existing_manifest(
        &self,
        config: &StoreBackendConfig,
    ) -> Result<Option<StoreSchemaManifest>> {
        let mf_rel = self.check_rel(MANIFEST_FILE)?;
        let max_bytes = self
            .capacity
            .snapshot_max_bytes
            .min(self.capacity.import_max_bytes)
            .max(4096);
        let Some(bytes) = self.io.read_file_optional(mf_rel, max_bytes)? else {
            return Ok(None);
        };
        let identity: Value = bm_core::compact_runtime::json::from_slice(&bytes)
            .map_err(|error| Error::config("embedded_store_manifest", error.to_string()))?;
        if identity.get("schema_id").and_then(Value::as_str) != Some(STORE_SCHEMA_ID)
            || identity.get("schema_version").and_then(Value::as_u64)
                != Some(u64::from(STORE_SCHEMA_VERSION))
        {
            return Err(Error::config(
                "store_rebuild_required",
                "persistent Embedded Store schema differs from this clean-break runtime; delete and recreate the Store",
            ));
        }
        let manifest: StoreSchemaManifest = bm_core::compact_runtime::json::from_value(identity)
            .map_err(|error| Error::config("embedded_store_manifest", error.to_string()))?;
        manifest.validate_against(
            config.backend,
            config.profile,
            config.memory_system_kind,
            "embedded_store_manifest",
        )?;
        Ok(Some(manifest))
    }

    fn recover_and_load(
        &self,
        guard: &mut u64,
        manifest: &StoreSchemaManifest,
        open_preflight: Option<&StoreOpenPreflight>,
    ) -> Result<(EmbeddedFlashLoadedState, StoreRepairReport)> {
        let stage = "embedded_store_open_preflight";
        let cap = self.recovery_ceiling;
        let snap_stg = self.check_rel(SNAPSHOT_STAGING_FILE)?;
        let snap_rel = self.check_rel(SNAPSHOT_FILE)?;
        let wal_rel = self.check_rel(WAL_LOG_FILE)?;
        let mut findings = Vec::new();

        if self.io.file_exists(snap_stg)? {
            self.io.remove_file_if_present(snap_stg)?;
            findings.push("discarded_incomplete_staging_snapshot".to_string());
        }

        let max_snap = cap.snapshot_max_bytes.saturating_mul(4).max(128 * 1024);
        let (snap_epoch, mut json, mut live_blobs, mut events) =
            if let Some(snap_bytes) = self.io.read_file_optional(snap_rel, max_snap)? {
                decode_compact_snapshot(&snap_bytes, WAL_REPAIR_STAGE)?
            } else {
                (0, BTreeMap::new(), BTreeMap::new(), Vec::new())
            };
        self.snapshot_epoch.store(snap_epoch, Ordering::Relaxed);

        let max_wal = self.wal_read_limit();
        if let Some(raw_wal) = self.io.read_file_optional(wal_rel, max_wal)? {
            let replay = decode_wal_stream(&raw_wal)?;
            let has_future = replay
                .frames
                .iter()
                .any(|f| f.base_snapshot_epoch > snap_epoch);
            let has_stale = replay
                .frames
                .iter()
                .any(|f| f.base_snapshot_epoch < snap_epoch);
            let has_current = replay
                .frames
                .iter()
                .any(|f| f.base_snapshot_epoch == snap_epoch);
            if has_future || (has_stale && has_current) {
                return Err(Error::config_code(
                    WAL_REPAIR_STAGE,
                    "wal_snapshot_epoch_mismatch",
                ));
            }
            if has_stale {
                self.io.remove_file_if_present(wal_rel)?;
                findings.push("discarded_stale_wal_after_snapshot_switch".to_string());
            } else {
                for frame in &replay.frames {
                    apply_redo_to_ram(&mut json, &mut events, &frame.wal.records);
                    for rec in &frame.wal.records {
                        match rec {
                            EmbeddedRedoRecord::PutBlob {
                                namespace,
                                key,
                                bytes,
                            } => {
                                let rel = self.write_blob_entry_locked(
                                    namespace,
                                    key,
                                    bytes,
                                    true,
                                    "embedded_store_transaction_recovery",
                                )?;
                                live_blobs
                                    .insert((namespace.clone(), key.clone()), (rel, bytes.len()));
                            }
                            EmbeddedRedoRecord::DeleteBlob { namespace, key } => {
                                live_blobs.remove(&(namespace.clone(), key.clone()));
                            }
                            _ => {}
                        }
                    }
                }
                if replay.truncated_tail {
                    findings.push("truncated_incomplete_wal_tail".to_string());
                    self.write_snapshot_locked(guard, &json, &live_blobs, &events)?;
                } else {
                    *lock_mutex(&self.wal_stats, stage, "embedded_wal_stats_poisoned")? =
                        (replay.frames.len(), replay.valid_bytes);
                }
            }
        }

        let mut preflight_docs = Vec::new();
        for ((ns, key), raw_val) in &json {
            enforce_logical_key_budget(cap, ns, key, stage)?;
            let val: Value = bm_core::compact_runtime::json::value_from_slice(raw_val)
                .map_err(|e| Error::config(stage, e.to_string()))?;
            admit_store_json_document(ns, key, &val, stage)?;
            if open_preflight.is_some() {
                preflight_docs.push(StoreSnapshotJsonDoc {
                    namespace: ns.clone(),
                    key: key.clone(),
                    value: val,
                });
            }
        }

        let mut blob_lengths = BTreeMap::new();
        let mut preflight_blobs = Vec::new();
        for ((ns, key), (rel, expected_len)) in &live_blobs {
            enforce_logical_key_budget(cap, ns, key, stage)?;
            if !matches!(
                classify_store_blob_address(ns, key, None)?,
                StoreAddressAdmission::Active(_)
            ) {
                return Err(Error::config_code(
                    stage,
                    "unsupported_embedded_blob_address",
                ));
            }
            let val = self.read_blob_at_rel_locked(rel, ns, key, *expected_len, cap, stage)?;
            blob_lengths.insert((ns.clone(), key.clone()), val.len());
            if open_preflight.is_some() {
                preflight_blobs.push(StoreSnapshotBlob {
                    namespace: ns.clone(),
                    key: key.clone(),
                    value: val,
                });
            }
        }

        if let Some(preflight) = open_preflight {
            let target_max_events = self.capacity.event_log_max_items.max(1);
            let mut trimmed = false;
            if events.len() >= target_max_events {
                while events.len() >= target_max_events {
                    if let Some(pos) = events
                        .iter()
                        .position(|ev| ev.kind == MemoryStoreEventKind::RuntimeLifecycle)
                    {
                        events.remove(pos);
                        trimmed = true;
                    } else {
                        break;
                    }
                }
            }
            let admit_cap = max_capacity(preflight.capacity(), cap);
            let snapshot = StoreSnapshot::new(
                manifest.clone(),
                preflight_docs,
                preflight_blobs,
                events.clone(),
            );
            preflight.admit_snapshot_with_budget(&snapshot, admit_cap, stage)?;
            if trimmed {
                self.write_snapshot_locked(guard, &json, &live_blobs, &events)?;
                findings.push("compacted_lifecycle_events_for_open".to_string());
            }
        }

        let live_rels: BTreeSet<&str> = live_blobs.values().map(|(rel, _)| rel.as_str()).collect();
        let mut swept_orphans = false;
        for name in self.io.list_files_optional(BLOB_LANE_DIR)? {
            let rel = format!("{BLOB_LANE_DIR}/{name}");
            if !live_rels.contains(rel.as_str()) {
                self.io.remove_file_if_present(&rel)?;
                swept_orphans = true;
            }
        }
        if swept_orphans {
            findings.push("swept_unreferenced_blob_files".to_string());
        }
        *lock_mutex(&self.live_blobs, stage, "embedded_live_blobs_poisoned")? = live_blobs;

        let mut event_ids = BTreeSet::new();
        for event in &events {
            enforce_event_key_budget(cap, event, stage)?;
            if !event_ids.insert(event.event_id.clone()) {
                return Err(Error::config_code(stage, "duplicate_embedded_event_id"));
            }
        }
        let report = if findings.is_empty() {
            StoreRepairReport::clean()
        } else {
            StoreRepairReport {
                checked: true,
                repaired: true,
                findings,
            }
        };
        Ok((
            EmbeddedFlashLoadedState {
                json,
                blob_lengths,
                events,
                event_ids,
            },
            report,
        ))
    }
}
