use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use bm_core::{Error, Result};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::{
    enforce_event_key_budget, enforce_logical_key_budget, store_budget_error,
    store_internal::embedded_vfs::normalize_vfs_path,
    store_internal::embedded_wal::{EmbeddedRedoRecord, EmbeddedRedoWal, WAL_REPAIR_STAGE},
    store_internal::platform::StoreOpenPreflight,
    store_internal::schema::{
        admit_store_json_document, classify_store_blob_address, StoreAddressAdmission,
    },
    store_internal::snapshot::StoreSnapshotBlob,
    store_internal::storage_io::EmbeddedStorageIo,
    store_internal::wal_log::{
        apply_redo_to_ram, decode_compact_snapshot, decode_wal_stream, encode_compact_snapshot,
        encode_wal_frame, SNAPSHOT_FILE, SNAPSHOT_STAGING_FILE, WAL_IDLE_CHECKPOINT_BYTES,
        WAL_IDLE_CHECKPOINT_FRAMES, WAL_LOG_FILE,
    },
    MemoryStoreEvent, MemoryStoreEventKind, StoreBackendConfig, StoreCapacityBudget,
    StorePathBudget, StoreRepairReport, StoreSchemaManifest, StoreSnapshot, StoreSnapshotJsonDoc,
    STORE_SCHEMA_ID, STORE_SCHEMA_VERSION,
};

const MANIFEST_FILE: &str = "mf.j";
const MANIFEST_STAGING_FILE: &str = "mf.t";
const BLOB_LANE_DIR: &str = "b";
const PHYSICAL_DIGEST_HEX_CHARS: usize = 20;
const BLOB_RECORD_MAGIC: &[u8; 5] = b"BMBL\x01";

static EMBEDDED_ROOT_GATES: OnceLock<Mutex<BTreeMap<PathBuf, Weak<Mutex<()>>>>> = OnceLock::new();

pub(crate) struct EmbeddedFlashLoadedState {
    pub json: BTreeMap<(String, String), Box<[u8]>>,
    pub blob_lengths: BTreeMap<(String, String), usize>,
    pub events: Vec<MemoryStoreEvent>,
    pub event_ids: BTreeSet<String>,
}

pub(crate) struct EmbeddedFlashStore {
    io: Arc<dyn EmbeddedStorageIo + Send + Sync>,
    root_gate: Arc<Mutex<()>>,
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

fn acquire_root_gate(root: &Path) -> Result<Arc<Mutex<()>>> {
    let registry = EMBEDDED_ROOT_GATES.get_or_init(|| Mutex::new(BTreeMap::new()));
    let mut map = registry
        .lock()
        .map_err(|_| Error::config("embedded_store_open", "embedded root registry poisoned"))?;
    map.retain(|_, weak| weak.strong_count() > 0);
    if let Some(existing) = map.get(root).and_then(Weak::upgrade) {
        return Ok(existing);
    }
    let gate = Arc::new(Mutex::new(()));
    map.insert(root.to_path_buf(), Arc::downgrade(&gate));
    Ok(gate)
}

fn address_digest_hex(lane_tag: &str, namespace: &str, key: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(lane_tag.as_bytes());
    hasher.update(b"\0");
    hasher.update(namespace.as_bytes());
    hasher.update(b"\0");
    hasher.update(key.as_bytes());
    let full = format!("{:x}", hasher.finalize());
    full[..PHYSICAL_DIGEST_HEX_CHARS].to_string()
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

    fn blob_rel(&self, namespace: &str, key: &str) -> Result<String> {
        let digest = address_digest_hex("blob", namespace, key);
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

    fn write_blob_entry_locked(
        &self,
        namespace: &str,
        key: &str,
        value: Option<&[u8]>,
        allow_torn_overwrite: bool,
        stage: &'static str,
    ) -> Result<()> {
        let rel = self.blob_rel(namespace, key)?;
        let max_bytes = self.max_blob_record_bytes(self.recovery_ceiling);
        if let Some(existing) = self.io.read_file_optional(&rel, max_bytes)? {
            match decode_blob_envelope(&existing, stage) {
                Ok((existing_ns, existing_key, _))
                    if existing_ns != namespace || existing_key != key =>
                {
                    return Err(Error::conflict(
                        "embedded_store_address_collision",
                        format!("embedded blob digest collision for {namespace}/{key}"),
                    ));
                }
                Ok(_) => {}
                Err(_) if allow_torn_overwrite => {}
                Err(error) => return Err(error),
            }
        }
        match value {
            Some(bytes) => {
                let raw = encode_blob_envelope(namespace, key, bytes)?;
                self.io.write_file_durable(&rel, &raw, self.fsync)
            }
            None => self.io.remove_file_if_present(&rel),
        }
    }

    pub(crate) fn read_blob_entry(
        &self,
        namespace: &str,
        key: &str,
        stage: &'static str,
    ) -> Result<Option<Vec<u8>>> {
        let _guard = self
            .root_gate
            .lock()
            .map_err(|_| Error::config(stage, "embedded root gate poisoned"))?;
        self.read_blob_entry_locked(namespace, key, self.capacity, stage)
    }

    fn read_blob_entry_locked(
        &self,
        namespace: &str,
        key: &str,
        ceiling: StoreCapacityBudget,
        stage: &'static str,
    ) -> Result<Option<Vec<u8>>> {
        let rel = self.blob_rel(namespace, key)?;
        let max_bytes = self.max_blob_record_bytes(ceiling);
        let Some(raw) = self.io.read_file_optional(&rel, max_bytes)? else {
            return Ok(None);
        };
        let (existing_ns, existing_key, val) = decode_blob_envelope(&raw, stage)?;
        if existing_ns != namespace || existing_key != key {
            return Err(Error::conflict(
                "embedded_store_address_collision",
                format!("embedded blob digest collision for {namespace}/{key}"),
            ));
        }
        Ok(Some(val))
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

    pub(crate) fn commit_redo_wal(&self, wal: &EmbeddedRedoWal) -> Result<()> {
        let frame = encode_wal_frame(wal)?;
        let _guard = self.root_gate.lock().map_err(|_| {
            Error::config_code("memory_write_transaction", "embedded_root_gate_poisoned")
        })?;
        for rec in &wal.records {
            if let EmbeddedRedoRecord::PutBlob {
                namespace,
                key,
                bytes,
            } = rec
            {
                self.write_blob_entry_locked(
                    namespace,
                    key,
                    Some(bytes),
                    false,
                    "memory_write_transaction",
                )?;
            }
        }
        let wal_rel = self.check_rel(WAL_LOG_FILE)?;
        self.io.append_file_durable(wal_rel, &frame, self.fsync)?;
        for rec in &wal.records {
            if let EmbeddedRedoRecord::DeleteBlob { namespace, key } = rec {
                self.write_blob_entry_locked(
                    namespace,
                    key,
                    None,
                    false,
                    "memory_write_transaction",
                )?;
            }
        }
        let mut stats = self.wal_stats.lock().unwrap_or_else(|e| e.into_inner());
        stats.0 = stats.0.saturating_add(1);
        stats.1 = stats.1.saturating_add(frame.len());
        Ok(())
    }

    #[allow(dead_code)]
    pub(crate) fn checkpoint_if_needed(
        &self,
        json: &BTreeMap<(String, String), Box<[u8]>>,
        events: &[MemoryStoreEvent],
        force: bool,
    ) -> Result<bool> {
        let _guard = self
            .root_gate
            .lock()
            .map_err(|_| Error::config("embedded_store_sync", "embedded root gate poisoned"))?;
        let (frames, bytes) = *self.wal_stats.lock().unwrap_or_else(|e| e.into_inner());
        let should = if force {
            frames > 0 || bytes > 0
        } else {
            frames >= WAL_IDLE_CHECKPOINT_FRAMES || bytes >= WAL_IDLE_CHECKPOINT_BYTES
        };
        if !should {
            return Ok(false);
        }
        self.write_snapshot_locked(json, events)?;
        Ok(true)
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
        let _guard = self
            .root_gate
            .lock()
            .map_err(|_| Error::config("embedded_store_sync", "embedded root gate poisoned"))?;
        for name in self.io.list_files_optional(BLOB_LANE_DIR)? {
            let rel = format!("{BLOB_LANE_DIR}/{name}");
            self.io.remove_file_if_present(&rel)?;
        }
        for ((ns, key), val) in retained_blobs {
            self.write_blob_entry_locked(ns, key, Some(val), false, "embedded_store_sync")?;
        }
        self.write_snapshot_locked(json, events)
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
            wal_stats: Mutex::new((0, 0)),
            fsync: config.fsync,
            capacity,
            recovery_ceiling,
            path_budget: config.path_budget,
        };
        let _guard = gate_ref
            .lock()
            .map_err(|_| Error::config("embedded_store_open", "embedded root gate poisoned"))?;
        let mf_stg = store.check_rel(MANIFEST_STAGING_FILE)?;
        let mf_rel = store.check_rel(MANIFEST_FILE)?;
        store.io.remove_file_if_present(mf_stg)?;

        let existing_manifest = store.read_existing_manifest(config)?;
        if existing_manifest.is_none() {
            store.ensure_empty_without_manifest()?;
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
        let (loaded, repair) = store.recover_and_load(&manifest, open_preflight)?;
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
        let (mut json, mut events) =
            if let Some(snap_bytes) = self.io.read_file_optional(snap_rel, max_snap)? {
                decode_compact_snapshot(&snap_bytes, WAL_REPAIR_STAGE)?
            } else {
                (BTreeMap::new(), Vec::new())
            };

        let max_wal = cap
            .import_max_bytes
            .saturating_add(cap.blob_max_bytes.saturating_mul(2))
            .max(128 * 1024);
        if let Some(raw_wal) = self.io.read_file_optional(wal_rel, max_wal)? {
            let replay = decode_wal_stream(&raw_wal)?;
            for frame in &replay.frames {
                apply_redo_to_ram(&mut json, &mut events, &frame.records);
                for rec in &frame.records {
                    match rec {
                        EmbeddedRedoRecord::PutBlob {
                            namespace,
                            key,
                            bytes,
                        } => {
                            self.write_blob_entry_locked(
                                namespace,
                                key,
                                Some(bytes),
                                true,
                                "embedded_store_transaction_recovery",
                            )?;
                        }
                        EmbeddedRedoRecord::DeleteBlob { namespace, key } => {
                            self.write_blob_entry_locked(
                                namespace,
                                key,
                                None,
                                true,
                                "embedded_store_transaction_recovery",
                            )?;
                        }
                        _ => {}
                    }
                }
            }
            if replay.truncated_tail {
                findings.push("truncated_incomplete_wal_tail".to_string());
                self.write_snapshot_locked(&json, &events)?;
            } else {
                *self.wal_stats.lock().unwrap_or_else(|e| e.into_inner()) =
                    (replay.frames.len(), replay.valid_bytes);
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
        let max_blob = self.max_blob_record_bytes(cap);
        for name in self.io.list_files_optional(BLOB_LANE_DIR)? {
            let rel = format!("{BLOB_LANE_DIR}/{name}");
            let Some(raw) = self.io.read_file_optional(&rel, max_blob)? else {
                continue;
            };
            let (ns, key, val) = decode_blob_envelope(&raw, stage)?;
            if self.blob_rel(&ns, &key)? != rel {
                return Err(Error::config_code(stage, "embedded_blob_digest_mismatch"));
            }
            enforce_logical_key_budget(cap, &ns, &key, stage)?;
            if !matches!(
                classify_store_blob_address(&ns, &key, None)?,
                StoreAddressAdmission::Active(_)
            ) {
                return Err(Error::config_code(
                    stage,
                    "unsupported_embedded_blob_address",
                ));
            }
            blob_lengths.insert((ns.clone(), key.clone()), val.len());
            if open_preflight.is_some() {
                preflight_blobs.push(StoreSnapshotBlob {
                    namespace: ns,
                    key,
                    value: val,
                });
            }
        }

        if let Some(preflight) = open_preflight {
            let target_max_events = self.capacity.event_log_max_items.max(1);
            if events.len() >= target_max_events {
                let mut trimmed = false;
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
                if trimmed {
                    self.write_snapshot_locked(&json, &events)?;
                    findings.push("compacted_lifecycle_events_for_open".to_string());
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
        }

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
