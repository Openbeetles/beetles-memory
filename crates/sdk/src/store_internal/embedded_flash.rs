use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use bm_core::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::{
    enforce_event_key_budget, enforce_logical_key_budget, store_budget_error,
    store_internal::embedded_wal::{
        write_and_activate_atomic, EmbeddedRedoRecord, EmbeddedRedoWal, COMMITTED_WAL_FILE,
        STAGING_WAL_FILE, WAL_REPAIR_STAGE,
    },
    store_internal::platform::StoreOpenPreflight,
    store_internal::schema::{
        admit_store_json_document, classify_store_blob_address, StoreAddressAdmission,
    },
    store_internal::snapshot::StoreSnapshotBlob,
    MemoryStoreEvent, MemoryStoreEventKind, StoreBackendConfig, StoreCapacityBudget,
    StorePathBudget, StoreRepairReport, StoreSchemaManifest, StoreSnapshot, StoreSnapshotJsonDoc,
    STORE_SCHEMA_ID, STORE_SCHEMA_VERSION,
};

const MANIFEST_FILE: &str = "mf.j";
const MANIFEST_STAGING_FILE: &str = "mf.t";
const EVENTS_FILE: &str = "ev.jl";
const EVENTS_STAGING_FILE: &str = "ev.t";
const JSON_LANE_DIR: &str = "j";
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
    root: PathBuf,
    root_gate: Arc<Mutex<()>>,
    persisted_event_count: Mutex<usize>,
    fsync: bool,
    capacity: StoreCapacityBudget,
    recovery_ceiling: StoreCapacityBudget,
    path_budget: StorePathBudget,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct EmbeddedJsonEnvelope {
    n: String,
    k: String,
    v: Value,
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
    for segment in rel.split('/') {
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

fn encode_json_envelope_raw(namespace: &str, key: &str, raw_json: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(24 + namespace.len() + key.len() + raw_json.len());
    out.extend_from_slice(b"{\"n\":");
    out.extend_from_slice(
        &bm_core::compact_runtime::json::to_vec(namespace)
            .map_err(|e| Error::config("embedded_store_json", e.to_string()))?,
    );
    out.extend_from_slice(b",\"k\":");
    out.extend_from_slice(
        &bm_core::compact_runtime::json::to_vec(key)
            .map_err(|e| Error::config("embedded_store_json", e.to_string()))?,
    );
    out.extend_from_slice(b",\"v\":");
    out.extend_from_slice(raw_json);
    out.push(b'}');
    Ok(out)
}

fn read_blob_header_only(
    path: &Path,
    max_header_bytes: usize,
    max_val_bytes: usize,
    stage: &'static str,
) -> Result<Option<(String, String, usize)>> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(Error::io(stage, error)),
    };
    let file_len = usize::try_from(
        file.metadata()
            .map_err(|error| Error::io(stage, error))?
            .len(),
    )
    .map_err(|_| store_budget_error("embedded blob file length overflow"))?;
    let mut hdr = [0u8; 13];
    file.read_exact(&mut hdr)
        .map_err(|_| Error::config_code(stage, "truncated_embedded_blob_header"))?;
    if &hdr[..5] != BLOB_RECORD_MAGIC {
        return Err(Error::config_code(stage, "invalid_embedded_blob_magic"));
    }
    let ns_len = u16::from_be_bytes([hdr[5], hdr[6]]) as usize;
    let key_len = u16::from_be_bytes([hdr[7], hdr[8]]) as usize;
    let val_len = u32::from_be_bytes([hdr[9], hdr[10], hdr[11], hdr[12]]) as usize;
    if val_len > max_val_bytes {
        return Err(store_budget_error("embedded blob value exceeds ceiling"));
    }
    let meta_len = ns_len
        .checked_add(key_len)
        .ok_or_else(|| Error::config_code(stage, "blob_header_overflow"))?;
    if meta_len > max_header_bytes {
        return Err(store_budget_error(
            "embedded blob key header exceeds ceiling",
        ));
    }
    let expected_total = 13usize
        .checked_add(meta_len)
        .and_then(|acc| acc.checked_add(val_len))
        .ok_or_else(|| Error::config_code(stage, "blob_length_overflow"))?;
    if file_len != expected_total {
        return Err(Error::config_code(stage, "embedded_blob_length_mismatch"));
    }
    let mut meta = vec![0u8; meta_len];
    file.read_exact(&mut meta)
        .map_err(|error| Error::io(stage, error))?;
    let ns = std::str::from_utf8(&meta[..ns_len])
        .map_err(|_| Error::config_code(stage, "invalid_blob_ns_utf8"))?
        .to_owned();
    let key = std::str::from_utf8(&meta[ns_len..])
        .map_err(|_| Error::config_code(stage, "invalid_blob_key_utf8"))?
        .to_owned();
    Ok(Some((ns, key, val_len)))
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

fn read_file_bounded(
    path: &Path,
    max_bytes: usize,
    stage: &'static str,
) -> Result<Option<Vec<u8>>> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(Error::io(stage, error)),
    };
    let mut buf = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        let n = file
            .read(&mut chunk)
            .map_err(|error| Error::io(stage, error))?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.len() > max_bytes {
            return Err(store_budget_error(format!(
                "{stage} file {} exceeds max bytes {max_bytes}",
                path.display()
            )));
        }
    }
    Ok(Some(buf))
}

fn write_bytes_durable(path: &Path, data: &[u8], fsync: bool, stage: &'static str) -> Result<()> {
    let mut file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(path)
        .map_err(|error| Error::io(stage, error))?;
    file.write_all(data)
        .map_err(|error| Error::io(stage, error))?;
    if fsync {
        file.sync_all().map_err(|error| Error::io(stage, error))?;
    }
    Ok(())
}

fn remove_file_if_present(path: &Path, stage: &'static str) -> Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(Error::io(stage, error)),
    }
}

impl EmbeddedFlashStore {
    fn rel_path(&self, rel: &str) -> Result<PathBuf> {
        validate_rel_path_budget(rel, self.path_budget)?;
        Ok(self.root.join(rel))
    }

    fn json_path(&self, namespace: &str, key: &str) -> Result<PathBuf> {
        let digest = address_digest_hex("json", namespace, key);
        let rel = format!("{JSON_LANE_DIR}/{digest}.j");
        self.rel_path(&rel)
    }

    fn blob_path(&self, namespace: &str, key: &str) -> Result<PathBuf> {
        let digest = address_digest_hex("blob", namespace, key);
        let rel = format!("{BLOB_LANE_DIR}/{digest}.b");
        self.rel_path(&rel)
    }

    fn manifest_path(&self) -> Result<PathBuf> {
        self.rel_path(MANIFEST_FILE)
    }

    fn manifest_staging_path(&self) -> Result<PathBuf> {
        self.rel_path(MANIFEST_STAGING_FILE)
    }

    fn staging_wal_path(&self) -> Result<PathBuf> {
        self.rel_path(STAGING_WAL_FILE)
    }

    fn committed_wal_path(&self) -> Result<PathBuf> {
        self.rel_path(COMMITTED_WAL_FILE)
    }

    fn events_path(&self) -> Result<PathBuf> {
        self.rel_path(EVENTS_FILE)
    }

    fn events_staging_path(&self) -> Result<PathBuf> {
        self.rel_path(EVENTS_STAGING_FILE)
    }

    fn write_json_raw_entry(
        &self,
        namespace: &str,
        key: &str,
        raw_json: Option<&[u8]>,
        allow_torn_overwrite: bool,
        stage: &'static str,
    ) -> Result<()> {
        let path = self.json_path(namespace, key)?;
        let cap = self.recovery_ceiling;
        let max_record_bytes = cap
            .snapshot_max_bytes
            .saturating_add(cap.logical_namespace_max_bytes)
            .saturating_add(cap.logical_key_max_bytes)
            .saturating_add(256);
        if let Some(existing_bytes) = read_file_bounded(&path, max_record_bytes, stage)? {
            match bm_core::compact_runtime::json::from_slice::<EmbeddedJsonEnvelope>(
                &existing_bytes,
            ) {
                Ok(existing) if existing.n != namespace || existing.k != key => {
                    return Err(Error::conflict(
                        "embedded_store_address_collision",
                        format!("embedded JSON digest collision for {namespace}/{key}"),
                    ));
                }
                Ok(_) => {}
                Err(_) if allow_torn_overwrite => {}
                Err(error) => return Err(Error::config(stage, error.to_string())),
            }
        }
        match raw_json {
            Some(raw_val) => {
                let raw = encode_json_envelope_raw(namespace, key, raw_val)?;
                write_bytes_durable(&path, &raw, self.fsync, stage)
            }
            None => remove_file_if_present(&path, stage),
        }
    }

    fn write_blob_entry(
        &self,
        namespace: &str,
        key: &str,
        value: Option<&[u8]>,
        allow_torn_overwrite: bool,
        stage: &'static str,
    ) -> Result<()> {
        let path = self.blob_path(namespace, key)?;
        let max_record_bytes = self
            .capacity
            .blob_max_bytes
            .saturating_add(self.capacity.logical_namespace_max_bytes)
            .saturating_add(self.capacity.logical_key_max_bytes)
            .saturating_add(64);
        if let Some(existing_bytes) = read_file_bounded(&path, max_record_bytes, stage)? {
            match decode_blob_envelope(&existing_bytes, stage) {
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
                write_bytes_durable(&path, &raw, self.fsync, stage)
            }
            None => remove_file_if_present(&path, stage),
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
        self.read_blob_entry_locked(namespace, key, stage)
    }

    fn read_blob_entry_locked(
        &self,
        namespace: &str,
        key: &str,
        stage: &'static str,
    ) -> Result<Option<Vec<u8>>> {
        let path = self.blob_path(namespace, key)?;
        let max_record_bytes = self
            .capacity
            .blob_max_bytes
            .saturating_add(self.capacity.logical_namespace_max_bytes)
            .saturating_add(self.capacity.logical_key_max_bytes)
            .saturating_add(64);
        let Some(raw) = read_file_bounded(&path, max_record_bytes, stage)? else {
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

    fn append_events_lines(&self, events: &[MemoryStoreEvent], stage: &'static str) -> Result<()> {
        if events.is_empty() {
            return Ok(());
        }
        let path = self.events_path()?;
        let mut buf = Vec::new();
        for event in events {
            let line = bm_core::compact_runtime::json::to_vec(event)
                .map_err(|error| Error::config(stage, error.to_string()))?;
            buf.extend_from_slice(&line);
            buf.push(b'\n');
        }
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(|error| Error::io(stage, error))?;
        file.write_all(&buf)
            .map_err(|error| Error::io(stage, error))?;
        if self.fsync {
            file.sync_all().map_err(|error| Error::io(stage, error))?;
        }
        Ok(())
    }

    fn apply_events_append(
        &self,
        prefix_len: usize,
        max_items: usize,
        events: &[MemoryStoreEvent],
        is_recovery: bool,
        stage: &'static str,
    ) -> Result<()> {
        let mut persisted_count = self
            .persisted_event_count
            .lock()
            .map_err(|_| Error::config(stage, "embedded event count mutex poisoned"))?;
        let next_len = prefix_len.saturating_add(events.len());
        if !is_recovery && *persisted_count == prefix_len && next_len <= max_items {
            self.append_events_lines(events, stage)?;
            *persisted_count = next_len;
            return Ok(());
        }
        let current = self.read_events_file(Some(prefix_len), self.recovery_ceiling, stage)?;
        if current.len() < prefix_len {
            return Err(Error::config_code(
                WAL_REPAIR_STAGE,
                "embedded_event_log_shorter_than_prefix",
            ));
        }
        let mut rebuilt = current;
        rebuilt.extend(events.iter().cloned());
        while rebuilt.len() > max_items && max_items > 0 {
            rebuilt.remove(0);
        }
        self.rewrite_events_file(&rebuilt, stage)?;
        *persisted_count = rebuilt.len();
        Ok(())
    }

    fn rewrite_events_file(&self, events: &[MemoryStoreEvent], stage: &'static str) -> Result<()> {
        let path = self.events_path()?;
        let staging = self.events_staging_path()?;
        if events.is_empty() {
            remove_file_if_present(&staging, stage)?;
            return remove_file_if_present(&path, stage);
        }
        let mut buf = Vec::new();
        for event in events {
            let line = bm_core::compact_runtime::json::to_vec(event)
                .map_err(|error| Error::config(stage, error.to_string()))?;
            buf.extend_from_slice(&line);
            buf.push(b'\n');
        }
        write_and_activate_atomic(&staging, &path, &buf, self.fsync, stage)
    }

    fn read_events_file(
        &self,
        max_events: Option<usize>,
        limit_budget: StoreCapacityBudget,
        stage: &'static str,
    ) -> Result<Vec<MemoryStoreEvent>> {
        if max_events == Some(0) {
            return Ok(Vec::new());
        }
        let path = self.events_path()?;
        let file = match File::open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(Error::io(stage, error)),
        };
        let mut reader = BufReader::new(file);
        let mut line = String::new();
        let mut events = Vec::new();
        let mut seen = BTreeSet::new();
        let mut total_bytes = 0usize;
        let max_event_bytes = limit_budget.snapshot_max_bytes.saturating_mul(2).max(4096);
        loop {
            if max_events.is_some_and(|limit| events.len() >= limit) {
                break;
            }
            line.clear();
            let n = reader
                .read_line(&mut line)
                .map_err(|error| Error::io(stage, error))?;
            if n == 0 {
                break;
            }
            total_bytes = total_bytes
                .checked_add(n)
                .ok_or_else(|| store_budget_error("embedded event log byte count overflow"))?;
            if total_bytes > max_event_bytes {
                return Err(store_budget_error(
                    "embedded event log bytes exceed ceiling",
                ));
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if events.len() >= limit_budget.event_log_max_items {
                return Err(store_budget_error("embedded event count exceeds ceiling"));
            }
            let event: MemoryStoreEvent = bm_core::compact_runtime::json::from_str(trimmed)
                .map_err(|error| Error::config(stage, error.to_string()))?;
            enforce_event_key_budget(limit_budget, &event, stage)?;
            if !seen.insert(event.event_id.clone()) {
                return Err(Error::config_code(stage, "duplicate_embedded_event_id"));
            }
            events.push(event);
        }
        Ok(events)
    }

    fn apply_redo_records(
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
                    self.write_json_raw_entry(namespace, key, Some(raw_json), is_recovery, stage)?;
                }
                EmbeddedRedoRecord::DeleteJson { namespace, key } => {
                    self.write_json_raw_entry(namespace, key, None, is_recovery, stage)?;
                }
                EmbeddedRedoRecord::PutBlob {
                    namespace,
                    key,
                    bytes,
                } => {
                    self.write_blob_entry(namespace, key, Some(bytes), is_recovery, stage)?;
                }
                EmbeddedRedoRecord::DeleteBlob { namespace, key } => {
                    self.write_blob_entry(namespace, key, None, is_recovery, stage)?;
                }
                EmbeddedRedoRecord::AppendEvents {
                    prefix_len,
                    max_items,
                    events,
                } => {
                    self.apply_events_append(*prefix_len, *max_items, events, is_recovery, stage)?;
                }
                EmbeddedRedoRecord::ReplaceEvents { events } => {
                    let mut cnt = self
                        .persisted_event_count
                        .lock()
                        .map_err(|_| Error::config(stage, "embedded event count mutex poisoned"))?;
                    self.rewrite_events_file(events, stage)?;
                    *cnt = events.len();
                }
            }
        }
        Ok(())
    }

    pub(crate) fn commit_redo_wal(&self, wal: &EmbeddedRedoWal) -> Result<()> {
        let _guard = self.root_gate.lock().map_err(|_| {
            Error::config_code("memory_write_transaction", "embedded_root_gate_poisoned")
        })?;
        let staging_path = self.staging_wal_path()?;
        let committed_path = self.committed_wal_path()?;
        let encoded = wal.encode()?;
        write_and_activate_atomic(
            &staging_path,
            &committed_path,
            &encoded,
            self.fsync,
            "memory_write_transaction",
        )?;
        self.apply_redo_records(&wal.records, false, "memory_write_transaction")?;
        remove_file_if_present(&committed_path, "memory_write_transaction")
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    pub(crate) fn write_blob_direct(
        &self,
        namespace: &str,
        key: &str,
        value: Option<&[u8]>,
    ) -> Result<()> {
        let _guard = self
            .root_gate
            .lock()
            .map_err(|_| Error::config("embedded_store_sync", "embedded root gate poisoned"))?;
        self.write_blob_entry(namespace, key, value, false, "embedded_store_sync")
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    pub(crate) fn write_json_direct(
        &self,
        namespace: &str,
        key: &str,
        raw_json: Option<&[u8]>,
    ) -> Result<()> {
        let _guard = self
            .root_gate
            .lock()
            .map_err(|_| Error::config("embedded_store_sync", "embedded root gate poisoned"))?;
        self.write_json_raw_entry(namespace, key, raw_json, false, "embedded_store_sync")
    }

    pub(crate) fn rewrite_events_durable(&self, events: &[MemoryStoreEvent]) -> Result<()> {
        let _guard = self
            .root_gate
            .lock()
            .map_err(|_| Error::config("embedded_store_sync", "embedded root gate poisoned"))?;
        let mut persisted_count = self.persisted_event_count.lock().map_err(|_| {
            Error::config("embedded_store_sync", "embedded event count mutex poisoned")
        })?;
        self.rewrite_events_file(events, "embedded_store_sync")?;
        *persisted_count = events.len();
        Ok(())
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
        let mut persisted_count = self.persisted_event_count.lock().map_err(|_| {
            Error::config("embedded_store_sync", "embedded event count mutex poisoned")
        })?;
        clear_lane_dir(&self.root.join(JSON_LANE_DIR), "embedded_store_sync")?;
        clear_lane_dir(&self.root.join(BLOB_LANE_DIR), "embedded_store_sync")?;
        for ((ns, key), raw_val) in json {
            self.write_json_raw_entry(ns, key, Some(raw_val), false, "embedded_store_sync")?;
        }
        for ((ns, key), val) in retained_blobs {
            self.write_blob_entry(ns, key, Some(val), false, "embedded_store_sync")?;
        }
        self.rewrite_events_file(events, "embedded_store_sync")?;
        *persisted_count = events.len();
        Ok(())
    }
}

#[cfg(feature = "nonproduction-replay-harness")]
fn clear_lane_dir(dir: &Path, stage: &'static str) -> Result<()> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(Error::io(stage, error)),
    };
    for entry in entries {
        let entry = entry.map_err(|error| Error::io(stage, error))?;
        remove_file_if_present(&entry.path(), stage)?;
    }
    Ok(())
}

fn dir_has_any_entry(dir: &Path, stage: &'static str) -> Result<bool> {
    let mut entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(Error::io(stage, error)),
    };
    match entries.next() {
        Some(Ok(_)) => Ok(true),
        Some(Err(error)) => Err(Error::io(stage, error)),
        None => Ok(false),
    }
}

impl EmbeddedFlashStore {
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
        let root = config
            .data_path
            .clone()
            .ok_or_else(|| Error::config("embedded_store_open", "embedded store root required"))?;
        fs::create_dir_all(&root).map_err(|error| Error::io("embedded_store_open", error))?;
        let root_gate = acquire_root_gate(&root)?;
        let gate_ref = Arc::clone(&root_gate);
        let recovery_ceiling = profile_recovery_ceiling(config.profile, capacity);
        let store = Self {
            root,
            root_gate,
            persisted_event_count: Mutex::new(0),
            fsync: config.fsync,
            capacity,
            recovery_ceiling,
            path_budget: config.path_budget,
        };
        let _guard = gate_ref
            .lock()
            .map_err(|_| Error::config("embedded_store_open", "embedded root gate poisoned"))?;
        remove_file_if_present(&store.manifest_staging_path()?, "embedded_store_open")?;
        remove_file_if_present(&store.events_staging_path()?, "embedded_store_open")?;

        let existing_manifest = store.read_existing_manifest(config)?;
        if existing_manifest.is_none() {
            store.ensure_empty_without_manifest()?;
            fs::create_dir_all(store.rel_path(JSON_LANE_DIR)?)
                .map_err(|e| Error::io("embedded_store_open", e))?;
            fs::create_dir_all(store.rel_path(BLOB_LANE_DIR)?)
                .map_err(|e| Error::io("embedded_store_open", e))?;
            let manifest = StoreSchemaManifest::new(config.backend, config.profile, now_secs);
            if let Some(preflight) = open_preflight {
                let empty =
                    StoreSnapshot::new(manifest.clone(), Vec::new(), Vec::new(), Vec::new());
                preflight.admit_snapshot(&empty, "embedded_store_open_preflight")?;
            }
            let bytes = bm_core::compact_runtime::json::to_vec(&manifest)
                .map_err(|e| Error::config("embedded_store_manifest", e.to_string()))?;
            write_and_activate_atomic(
                &store.manifest_staging_path()?,
                &store.manifest_path()?,
                &bytes,
                store.fsync,
                "embedded_store_manifest",
            )?;
            let loaded = EmbeddedFlashLoadedState {
                json: BTreeMap::new(),
                blob_lengths: BTreeMap::new(),
                events: Vec::new(),
                event_ids: BTreeSet::new(),
            };
            return Ok((store, loaded, StoreRepairReport::clean(), manifest));
        }

        let mut manifest = existing_manifest.expect("checked Some");
        fs::create_dir_all(store.rel_path(JSON_LANE_DIR)?)
            .map_err(|e| Error::io("embedded_store_open", e))?;
        fs::create_dir_all(store.rel_path(BLOB_LANE_DIR)?)
            .map_err(|e| Error::io("embedded_store_open", e))?;
        let (loaded, repair) = store.recover_and_load(&manifest, open_preflight)?;
        *store
            .persisted_event_count
            .lock()
            .map_err(|_| Error::config("embedded_store_open", "embedded event count poisoned"))? =
            loaded.events.len();
        manifest.last_opened_at_unix_secs = now_secs;
        let manifest_bytes = bm_core::compact_runtime::json::to_vec(&manifest)
            .map_err(|e| Error::config("embedded_store_manifest", e.to_string()))?;
        write_and_activate_atomic(
            &store.manifest_staging_path()?,
            &store.manifest_path()?,
            &manifest_bytes,
            store.fsync,
            "embedded_store_manifest",
        )?;
        Ok((store, loaded, repair, manifest))
    }

    fn ensure_empty_without_manifest(&self) -> Result<()> {
        let has_files = self.staging_wal_path()?.exists()
            || self.committed_wal_path()?.exists()
            || self.events_path()?.exists()
            || dir_has_any_entry(&self.root.join(JSON_LANE_DIR), "embedded_store_manifest")?
            || dir_has_any_entry(&self.root.join(BLOB_LANE_DIR), "embedded_store_manifest")?;
        if has_files {
            return Err(Error::config(
                "embedded_store_manifest",
                "manifest is missing for a non-empty embedded store",
            ));
        }
        Ok(())
    }

    fn read_existing_manifest(
        &self,
        config: &StoreBackendConfig,
    ) -> Result<Option<StoreSchemaManifest>> {
        let max_bytes = self
            .capacity
            .snapshot_max_bytes
            .min(self.capacity.import_max_bytes)
            .max(4096);
        let Some(bytes) =
            read_file_bounded(&self.manifest_path()?, max_bytes, "embedded_store_manifest")?
        else {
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
        let staging_path = self.staging_wal_path()?;
        let committed_path = self.committed_wal_path()?;
        let had_staging = staging_path.exists();
        if had_staging {
            remove_file_if_present(&staging_path, "embedded_store_transaction_recovery")?;
        }

        let max_wal = self
            .recovery_ceiling
            .import_max_bytes
            .saturating_add(self.recovery_ceiling.blob_max_bytes.saturating_mul(2))
            .max(32 * 1024);
        let mut findings = Vec::new();
        if let Some(raw_wal) = read_file_bounded(&committed_path, max_wal, WAL_REPAIR_STAGE)? {
            let wal = EmbeddedRedoWal::decode(&raw_wal)?;
            self.apply_redo_records(&wal.records, true, "embedded_store_transaction_recovery")?;
            remove_file_if_present(&committed_path, "embedded_store_transaction_recovery")?;
            findings.push("replayed_committed_redo_wal".to_string());
        } else if had_staging {
            findings.push("discarded_incomplete_staging_wal".to_string());
        }

        let loaded = self.load_disk_state(manifest, open_preflight, &mut findings)?;
        let report = if findings.is_empty() {
            StoreRepairReport::clean()
        } else {
            StoreRepairReport {
                checked: true,
                repaired: true,
                findings,
            }
        };
        Ok((loaded, report))
    }

    fn load_disk_state(
        &self,
        manifest: &StoreSchemaManifest,
        open_preflight: Option<&StoreOpenPreflight>,
        findings: &mut Vec<String>,
    ) -> Result<EmbeddedFlashLoadedState> {
        let stage = "embedded_store_open_preflight";
        let cap = self.recovery_ceiling;
        let mut json = BTreeMap::new();
        let mut preflight_docs = Vec::new();
        let max_json_file = cap
            .snapshot_max_bytes
            .saturating_add(cap.logical_namespace_max_bytes)
            .saturating_add(cap.logical_key_max_bytes)
            .saturating_add(256);

        for entry in fs::read_dir(self.rel_path(JSON_LANE_DIR)?).map_err(|e| Error::io(stage, e))? {
            let entry = entry.map_err(|e| Error::io(stage, e))?;
            let path = entry.path();
            let Some(bytes) = read_file_bounded(&path, max_json_file, stage)? else {
                continue;
            };
            let env: EmbeddedJsonEnvelope = bm_core::compact_runtime::json::from_slice(&bytes)
                .map_err(|e| Error::config(stage, e.to_string()))?;
            if self.json_path(&env.n, &env.k)? != path {
                return Err(Error::config_code(stage, "embedded_json_digest_mismatch"));
            }
            enforce_logical_key_budget(cap, &env.n, &env.k, stage)?;
            admit_store_json_document(&env.n, &env.k, &env.v, stage)?;
            let compact = bm_core::compact_runtime::json::value_to_vec(&env.v)
                .map_err(|e| Error::config(stage, e.to_string()))?
                .into_boxed_slice();
            if open_preflight.is_some() {
                preflight_docs.push(StoreSnapshotJsonDoc {
                    namespace: env.n.clone(),
                    key: env.k.clone(),
                    value: env.v,
                });
            }
            json.insert((env.n, env.k), compact);
        }

        let mut blob_lengths = BTreeMap::new();
        let max_hdr = cap
            .logical_namespace_max_bytes
            .saturating_add(cap.logical_key_max_bytes)
            .saturating_add(64);
        for entry in fs::read_dir(self.rel_path(BLOB_LANE_DIR)?).map_err(|e| Error::io(stage, e))? {
            let entry = entry.map_err(|e| Error::io(stage, e))?;
            let path = entry.path();
            let Some((ns, key, val_len)) =
                read_blob_header_only(&path, max_hdr, cap.blob_max_bytes, stage)?
            else {
                continue;
            };
            if self.blob_path(&ns, &key)? != path {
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
            blob_lengths.insert((ns, key), val_len);
        }

        let mut events = self.read_events_file(None, cap, stage)?;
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
                    self.rewrite_events_file(&events, stage)?;
                    findings.push("compacted_lifecycle_events_for_open".to_string());
                }
            }
            let admit_cap = max_capacity(preflight.capacity(), cap);
            let mut preflight_blobs = Vec::new();
            for (ns, key) in blob_lengths.keys() {
                if let Some(val) = self.read_blob_entry_locked(ns, key, stage)? {
                    preflight_blobs.push(StoreSnapshotBlob {
                        namespace: ns.clone(),
                        key: key.clone(),
                        value: val,
                    });
                }
            }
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
            if !event_ids.insert(event.event_id.clone()) {
                return Err(Error::config_code(stage, "duplicate_embedded_event_id"));
            }
        }

        Ok(EmbeddedFlashLoadedState {
            json,
            blob_lengths,
            events,
            event_ids,
        })
    }
}
