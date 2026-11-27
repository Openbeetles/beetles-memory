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
    store_internal::platform::StoreOpenPreflight,
    store_internal::schema::{
        admit_store_json_document, classify_store_blob_address, StoreAddressAdmission,
    },
    store_internal::snapshot::StoreSnapshotBlob,
    MemoryStoreEvent, StoreBackendConfig, StoreCapacityBudget, StorePathBudget, StoreRepairReport,
    StoreSchemaManifest, StoreSnapshot, StoreSnapshotJsonDoc, STORE_SCHEMA_ID,
    STORE_SCHEMA_VERSION,
};

const MANIFEST_FILE: &str = "mf.j";
const PREPARED_JOURNAL_FILE: &str = "tp.j";
const COMMITTED_MARKER_FILE: &str = "tc.j";
const EVENTS_FILE: &str = "ev.jl";
const JSON_LANE_DIR: &str = "j";
const BLOB_LANE_DIR: &str = "b";
const PHYSICAL_DIGEST_HEX_CHARS: usize = 20;
const BLOB_RECORD_MAGIC: &[u8; 5] = b"BMBL\x01";
const TRANSACTION_REPAIR_REQUIRED_STAGE: &str = "memory_write_transaction_repair_required";

static EMBEDDED_ROOT_GATES: OnceLock<Mutex<BTreeMap<PathBuf, Weak<Mutex<()>>>>> = OnceLock::new();

pub(crate) struct EmbeddedFlashLoadedState {
    pub json: BTreeMap<(String, String), Value>,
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
    path_budget: StorePathBudget,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct EmbeddedJsonEnvelope {
    n: String,
    k: String,
    v: Value,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct EmbeddedJournalJsonEntry {
    pub namespace: String,
    pub key: String,
    pub value: Option<Value>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct EmbeddedJournalBlobEntry {
    pub namespace: String,
    pub key: String,
    pub value: Option<Vec<u8>>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum EmbeddedJournalEventsImage {
    Append {
        prefix_len: usize,
        events: Vec<MemoryStoreEvent>,
    },
    Replace {
        events: Vec<MemoryStoreEvent>,
    },
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct EmbeddedTransactionImage {
    pub json: Vec<EmbeddedJournalJsonEntry>,
    pub blobs: Vec<EmbeddedJournalBlobEntry>,
    pub events: EmbeddedJournalEventsImage,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct EmbeddedTransactionJournal {
    pub schema_version: u32,
    pub transaction_id: String,
    pub before: EmbeddedTransactionImage,
    pub after: EmbeddedTransactionImage,
    pub checksum: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct EmbeddedCommitMarker {
    schema_version: u32,
    transaction_id: String,
    journal_checksum: String,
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

impl EmbeddedTransactionJournal {
    pub(crate) fn new(
        transaction_id: String,
        before: EmbeddedTransactionImage,
        after: EmbeddedTransactionImage,
    ) -> Result<Self> {
        let mut journal = Self {
            schema_version: 1,
            transaction_id,
            before,
            after,
            checksum: String::new(),
        };
        journal.checksum = journal.expected_checksum()?;
        Ok(journal)
    }

    fn expected_checksum(&self) -> Result<String> {
        let payload = serde_json::to_vec(&(
            "embedded_tx_journal_v1",
            self.schema_version,
            &self.transaction_id,
            &self.before,
            &self.after,
        ))
        .map_err(|error| Error::config(TRANSACTION_REPAIR_REQUIRED_STAGE, error.to_string()))?;
        Ok(format!("sha256:{:x}", Sha256::digest(payload)))
    }

    fn verify(&self) -> Result<()> {
        if self.schema_version != 1 {
            return Err(Error::config(
                TRANSACTION_REPAIR_REQUIRED_STAGE,
                format!(
                    "unsupported embedded transaction journal schema {}",
                    self.schema_version
                ),
            ));
        }
        if self.checksum != self.expected_checksum()? {
            return Err(Error::config(
                TRANSACTION_REPAIR_REQUIRED_STAGE,
                "embedded transaction journal checksum mismatch",
            ));
        }
        Ok(())
    }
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

fn has_complete_journal_shape(bytes: &[u8]) -> bool {
    serde_json::from_slice::<Value>(bytes).is_ok_and(|value| {
        value.is_object()
            && value.get("schema_version").is_some()
            && value.get("transaction_id").is_some()
            && value.get("before").is_some()
            && value.get("after").is_some()
            && value.get("checksum").is_some()
    })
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

    fn prepared_journal_path(&self) -> Result<PathBuf> {
        self.rel_path(PREPARED_JOURNAL_FILE)
    }

    fn committed_marker_path(&self) -> Result<PathBuf> {
        self.rel_path(COMMITTED_MARKER_FILE)
    }

    fn events_path(&self) -> Result<PathBuf> {
        self.rel_path(EVENTS_FILE)
    }

    fn write_json_entry(
        &self,
        namespace: &str,
        key: &str,
        value: Option<&Value>,
        allow_torn_overwrite: bool,
        stage: &'static str,
    ) -> Result<()> {
        let path = self.json_path(namespace, key)?;
        let max_record_bytes = self
            .capacity
            .snapshot_max_bytes
            .saturating_add(self.capacity.logical_namespace_max_bytes)
            .saturating_add(self.capacity.logical_key_max_bytes)
            .saturating_add(256);
        if let Some(existing_bytes) = read_file_bounded(&path, max_record_bytes, stage)? {
            match serde_json::from_slice::<EmbeddedJsonEnvelope>(&existing_bytes) {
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
        match value {
            Some(value) => {
                let raw = serde_json::to_vec(&EmbeddedJsonEnvelope {
                    n: namespace.to_string(),
                    k: key.to_string(),
                    v: value.clone(),
                })
                .map_err(|error| Error::config(stage, error.to_string()))?;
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
            let line = serde_json::to_vec(event)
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

    fn apply_events_image(
        &self,
        events_image: &EmbeddedJournalEventsImage,
        is_recovery: bool,
        stage: &'static str,
    ) -> Result<()> {
        let mut persisted_count = self
            .persisted_event_count
            .lock()
            .map_err(|_| Error::config(stage, "embedded event count mutex poisoned"))?;
        match events_image {
            EmbeddedJournalEventsImage::Append { prefix_len, events } => {
                let next_len = prefix_len.saturating_add(events.len());
                if !is_recovery
                    && *persisted_count == *prefix_len
                    && next_len <= self.capacity.event_log_max_items
                {
                    self.append_events_lines(events, stage)?;
                    *persisted_count = next_len;
                    return Ok(());
                }
                let current = self.read_events_file(Some(*prefix_len), stage)?;
                if current.len() < *prefix_len {
                    return Err(Error::config(
                        TRANSACTION_REPAIR_REQUIRED_STAGE,
                        "embedded event log is shorter than journal prefix_len",
                    ));
                }
                let mut rebuilt = current;
                rebuilt.extend(events.iter().cloned());
                self.rewrite_events_file(&rebuilt, stage)?;
                *persisted_count = rebuilt.len();
                Ok(())
            }
            EmbeddedJournalEventsImage::Replace { events } => {
                self.rewrite_events_file(events, stage)?;
                *persisted_count = events.len();
                Ok(())
            }
        }
    }

    fn rewrite_events_file(&self, events: &[MemoryStoreEvent], stage: &'static str) -> Result<()> {
        let path = self.events_path()?;
        if events.is_empty() {
            return remove_file_if_present(&path, stage);
        }
        let mut buf = Vec::new();
        for event in events {
            let line = serde_json::to_vec(event)
                .map_err(|error| Error::config(stage, error.to_string()))?;
            buf.extend_from_slice(&line);
            buf.push(b'\n');
        }
        write_bytes_durable(&path, &buf, self.fsync, stage)
    }

    fn read_events_file(
        &self,
        max_events: Option<usize>,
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
            let max_event_bytes = self.capacity.snapshot_max_bytes.saturating_mul(2).max(4096);
            if total_bytes > max_event_bytes {
                return Err(store_budget_error(format!(
                    "{stage} event log bytes {total_bytes} exceed {max_event_bytes}"
                )));
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if events.len() >= self.capacity.event_log_max_items {
                return Err(store_budget_error(format!(
                    "{stage} event count exceeds {}",
                    self.capacity.event_log_max_items
                )));
            }
            let event: MemoryStoreEvent = serde_json::from_str(trimmed)
                .map_err(|error| Error::config(stage, error.to_string()))?;
            enforce_event_key_budget(self.capacity, &event, stage)?;
            if !seen.insert(event.event_id.clone()) {
                return Err(Error::config(
                    stage,
                    format!("duplicate embedded event id {}", event.event_id),
                ));
            }
            events.push(event);
        }
        Ok(events)
    }

    fn apply_image(
        &self,
        image: &EmbeddedTransactionImage,
        allow_torn_overwrite: bool,
        stage: &'static str,
    ) -> Result<()> {
        for entry in &image.json {
            self.write_json_entry(
                &entry.namespace,
                &entry.key,
                entry.value.as_ref(),
                allow_torn_overwrite,
                stage,
            )?;
        }
        for entry in &image.blobs {
            self.write_blob_entry(
                &entry.namespace,
                &entry.key,
                entry.value.as_deref(),
                allow_torn_overwrite,
                stage,
            )?;
        }
        self.apply_events_image(&image.events, allow_torn_overwrite, stage)
    }

    pub(crate) fn commit_journal(&self, journal: &EmbeddedTransactionJournal) -> Result<()> {
        let _guard = self.root_gate.lock().map_err(|_| {
            Error::config("memory_write_transaction", "embedded root gate poisoned")
        })?;
        journal.verify()?;
        let prepared_path = self.prepared_journal_path()?;
        let committed_path = self.committed_marker_path()?;
        let prepared_bytes = serde_json::to_vec(journal)
            .map_err(|error| Error::config("memory_write_transaction", error.to_string()))?;
        write_bytes_durable(
            &prepared_path,
            &prepared_bytes,
            self.fsync,
            "memory_write_transaction",
        )?;
        self.apply_image(&journal.after, false, "memory_write_transaction")?;
        let marker = EmbeddedCommitMarker {
            schema_version: 1,
            transaction_id: journal.transaction_id.clone(),
            journal_checksum: journal.checksum.clone(),
        };
        let marker_bytes = serde_json::to_vec(&marker)
            .map_err(|error| Error::config("memory_write_transaction", error.to_string()))?;
        write_bytes_durable(
            &committed_path,
            &marker_bytes,
            self.fsync,
            "memory_write_transaction",
        )?;
        remove_file_if_present(&prepared_path, "memory_write_transaction")?;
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
        value: Option<&Value>,
    ) -> Result<()> {
        let _guard = self
            .root_gate
            .lock()
            .map_err(|_| Error::config("embedded_store_sync", "embedded root gate poisoned"))?;
        self.write_json_entry(namespace, key, value, false, "embedded_store_sync")
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    pub(crate) fn rewrite_events_direct(&self, events: &[MemoryStoreEvent]) -> Result<()> {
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
        json: &BTreeMap<(String, String), Value>,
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
        for ((ns, key), val) in json {
            self.write_json_entry(ns, key, Some(val), false, "embedded_store_sync")?;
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
        let store = Self {
            root,
            root_gate,
            persisted_event_count: Mutex::new(0),
            fsync: config.fsync,
            capacity,
            path_budget: config.path_budget,
        };
        let _guard = gate_ref
            .lock()
            .map_err(|_| Error::config("embedded_store_open", "embedded root gate poisoned"))?;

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
            let bytes = serde_json::to_vec(&manifest)
                .map_err(|e| Error::config("embedded_store_manifest", e.to_string()))?;
            write_bytes_durable(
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
        let manifest_bytes = serde_json::to_vec(&manifest)
            .map_err(|e| Error::config("embedded_store_manifest", e.to_string()))?;
        write_bytes_durable(
            &store.manifest_path()?,
            &manifest_bytes,
            store.fsync,
            "embedded_store_manifest",
        )?;
        Ok((store, loaded, repair, manifest))
    }

    fn ensure_empty_without_manifest(&self) -> Result<()> {
        let has_files = self.prepared_journal_path()?.exists()
            || self.committed_marker_path()?.exists()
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
        let identity: Value = serde_json::from_slice(&bytes)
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
        let manifest: StoreSchemaManifest = serde_json::from_value(identity)
            .map_err(|error| Error::config("embedded_store_manifest", error.to_string()))?;
        manifest.validate_against(
            config.backend,
            config.profile,
            config.memory_system_kind,
            "embedded_store_manifest",
        )?;
        Ok(Some(manifest))
    }

    fn read_prepared_journal(&self) -> Result<Option<EmbeddedTransactionJournal>> {
        let max_bytes = self
            .capacity
            .import_max_bytes
            .saturating_add(self.capacity.blob_max_bytes.saturating_mul(3))
            .max(16 * 1024);
        let Some(bytes) = read_file_bounded(
            &self.prepared_journal_path()?,
            max_bytes,
            "embedded_store_transaction_recovery",
        )?
        else {
            return Ok(None);
        };
        let journal: EmbeddedTransactionJournal =
            serde_json::from_slice(&bytes).map_err(|error| {
                let stage = if has_complete_journal_shape(&bytes) {
                    TRANSACTION_REPAIR_REQUIRED_STAGE
                } else {
                    "store_transaction_recovery_required"
                };
                Error::config(
                    stage,
                    format!("embedded transaction journal is not recoverable: {error}"),
                )
            })?;
        journal.verify()?;
        Ok(Some(journal))
    }

    fn read_committed_marker(&self) -> Result<Option<EmbeddedCommitMarker>> {
        let Some(bytes) = read_file_bounded(
            &self.committed_marker_path()?,
            4096,
            TRANSACTION_REPAIR_REQUIRED_STAGE,
        )?
        else {
            return Ok(None);
        };
        let marker: EmbeddedCommitMarker = serde_json::from_slice(&bytes).map_err(|error| {
            Error::config(
                TRANSACTION_REPAIR_REQUIRED_STAGE,
                format!("corrupt embedded commit marker: {error}"),
            )
        })?;
        if marker.schema_version != 1 {
            return Err(Error::config(
                TRANSACTION_REPAIR_REQUIRED_STAGE,
                "unsupported embedded commit marker schema",
            ));
        }
        Ok(Some(marker))
    }

    fn recover_and_load(
        &self,
        manifest: &StoreSchemaManifest,
        open_preflight: Option<&StoreOpenPreflight>,
    ) -> Result<(EmbeddedFlashLoadedState, StoreRepairReport)> {
        let prepared = self.read_prepared_journal()?;
        let committed = self.read_committed_marker()?;
        match (prepared, committed) {
            (None, None) => {
                let loaded = self.load_disk_state_with_overlay(manifest, None, open_preflight)?;
                Ok((loaded, StoreRepairReport::clean()))
            }
            (None, Some(_marker)) => {
                let loaded = self.load_disk_state_with_overlay(manifest, None, open_preflight)?;
                remove_file_if_present(
                    &self.committed_marker_path()?,
                    "embedded_store_transaction_recovery",
                )?;
                Ok((
                    loaded,
                    StoreRepairReport {
                        checked: true,
                        repaired: true,
                        findings: vec!["cleaned_committed_marker".to_string()],
                    },
                ))
            }
            (Some(journal), Some(marker)) => {
                if marker.transaction_id != journal.transaction_id
                    || marker.journal_checksum != journal.checksum
                {
                    return Err(Error::config(
                        TRANSACTION_REPAIR_REQUIRED_STAGE,
                        "embedded commit marker does not match prepared journal",
                    ));
                }
                let loaded = self.load_disk_state_with_overlay(
                    manifest,
                    Some(&journal.after),
                    open_preflight,
                )?;
                self.apply_image(&journal.after, true, "embedded_store_transaction_recovery")?;
                remove_file_if_present(
                    &self.prepared_journal_path()?,
                    "embedded_store_transaction_recovery",
                )?;
                remove_file_if_present(
                    &self.committed_marker_path()?,
                    "embedded_store_transaction_recovery",
                )?;
                Ok((
                    loaded,
                    StoreRepairReport {
                        checked: true,
                        repaired: true,
                        findings: vec!["replayed_committed_journal".to_string()],
                    },
                ))
            }
            (Some(journal), None) => {
                let loaded = self.load_disk_state_with_overlay(
                    manifest,
                    Some(&journal.before),
                    open_preflight,
                )?;
                self.apply_image(&journal.before, true, "embedded_store_transaction_recovery")?;
                remove_file_if_present(
                    &self.prepared_journal_path()?,
                    "embedded_store_transaction_recovery",
                )?;
                Ok((
                    loaded,
                    StoreRepairReport {
                        checked: true,
                        repaired: true,
                        findings: vec!["rolled_back_prepared_journal".to_string()],
                    },
                ))
            }
        }
    }

    fn load_disk_state_with_overlay(
        &self,
        manifest: &StoreSchemaManifest,
        overlay: Option<&EmbeddedTransactionImage>,
        open_preflight: Option<&StoreOpenPreflight>,
    ) -> Result<EmbeddedFlashLoadedState> {
        let stage = "embedded_store_open_preflight";
        let mut skip_json_files = BTreeSet::new();
        let mut skip_blob_files = BTreeSet::new();
        if let Some(image) = overlay {
            for entry in &image.json {
                skip_json_files.insert(self.json_path(&entry.namespace, &entry.key)?);
            }
            for entry in &image.blobs {
                skip_blob_files.insert(self.blob_path(&entry.namespace, &entry.key)?);
            }
        }

        let mut json = BTreeMap::new();
        let max_json_file = self
            .capacity
            .snapshot_max_bytes
            .saturating_add(self.capacity.logical_namespace_max_bytes)
            .saturating_add(self.capacity.logical_key_max_bytes)
            .saturating_add(256);
        for entry in fs::read_dir(self.rel_path(JSON_LANE_DIR)?).map_err(|e| Error::io(stage, e))? {
            let entry = entry.map_err(|e| Error::io(stage, e))?;
            let path = entry.path();
            if skip_json_files.contains(&path) {
                continue;
            }
            let Some(bytes) = read_file_bounded(&path, max_json_file, stage)? else {
                continue;
            };
            let env: EmbeddedJsonEnvelope =
                serde_json::from_slice(&bytes).map_err(|e| Error::config(stage, e.to_string()))?;
            if self.json_path(&env.n, &env.k)? != path {
                return Err(Error::config(
                    stage,
                    "embedded JSON file name digest mismatch",
                ));
            }
            enforce_logical_key_budget(self.capacity, &env.n, &env.k, stage)?;
            admit_store_json_document(&env.n, &env.k, &env.v, stage)?;
            json.insert((env.n, env.k), env.v);
        }

        let mut blobs = BTreeMap::new();
        let max_blob_file = self
            .capacity
            .blob_max_bytes
            .saturating_add(self.capacity.logical_namespace_max_bytes)
            .saturating_add(self.capacity.logical_key_max_bytes)
            .saturating_add(64);
        for entry in fs::read_dir(self.rel_path(BLOB_LANE_DIR)?).map_err(|e| Error::io(stage, e))? {
            let entry = entry.map_err(|e| Error::io(stage, e))?;
            let path = entry.path();
            if skip_blob_files.contains(&path) {
                continue;
            }
            let Some(bytes) = read_file_bounded(&path, max_blob_file, stage)? else {
                continue;
            };
            let (ns, key, val) = decode_blob_envelope(&bytes, stage)?;
            if self.blob_path(&ns, &key)? != path {
                return Err(Error::config(
                    stage,
                    "embedded blob file name digest mismatch",
                ));
            }
            enforce_logical_key_budget(self.capacity, &ns, &key, stage)?;
            if !matches!(
                classify_store_blob_address(&ns, &key, Some(&val))?,
                StoreAddressAdmission::Active(_)
            ) {
                return Err(Error::config(
                    stage,
                    format!("unsupported embedded blob {ns}/{key}"),
                ));
            }
            blobs.insert((ns, key), val);
        }

        if let Some(image) = overlay {
            for entry in &image.json {
                match &entry.value {
                    Some(value) => {
                        enforce_logical_key_budget(
                            self.capacity,
                            &entry.namespace,
                            &entry.key,
                            stage,
                        )?;
                        admit_store_json_document(&entry.namespace, &entry.key, value, stage)?;
                        json.insert((entry.namespace.clone(), entry.key.clone()), value.clone());
                    }
                    None => {
                        json.remove(&(entry.namespace.clone(), entry.key.clone()));
                    }
                }
            }
            for entry in &image.blobs {
                match &entry.value {
                    Some(value) => {
                        enforce_logical_key_budget(
                            self.capacity,
                            &entry.namespace,
                            &entry.key,
                            stage,
                        )?;
                        if !matches!(
                            classify_store_blob_address(&entry.namespace, &entry.key, Some(value))?,
                            StoreAddressAdmission::Active(_)
                        ) {
                            return Err(Error::config(stage, "unsupported embedded overlay blob"));
                        }
                        blobs.insert((entry.namespace.clone(), entry.key.clone()), value.clone());
                    }
                    None => {
                        blobs.remove(&(entry.namespace.clone(), entry.key.clone()));
                    }
                }
            }
        }

        let events = match overlay.map(|img| &img.events) {
            Some(EmbeddedJournalEventsImage::Replace { events }) => events.clone(),
            Some(EmbeddedJournalEventsImage::Append { prefix_len, events }) => {
                let mut current = self.read_events_file(Some(*prefix_len), stage)?;
                if current.len() < *prefix_len {
                    return Err(Error::config(
                        TRANSACTION_REPAIR_REQUIRED_STAGE,
                        "embedded event log is shorter than journal prefix_len",
                    ));
                }
                current.extend(events.iter().cloned());
                current
            }
            None => self.read_events_file(None, stage)?,
        };

        let mut event_ids = BTreeSet::new();
        for event in &events {
            if !event_ids.insert(event.event_id.clone()) {
                return Err(Error::config(stage, "duplicate event id in embedded store"));
            }
        }

        if let Some(preflight) = open_preflight {
            let snapshot = StoreSnapshot::new(
                manifest.clone(),
                json.iter()
                    .map(|((namespace, key), value)| StoreSnapshotJsonDoc {
                        namespace: namespace.clone(),
                        key: key.clone(),
                        value: value.clone(),
                    })
                    .collect(),
                blobs
                    .iter()
                    .map(|((namespace, key), value)| StoreSnapshotBlob {
                        namespace: namespace.clone(),
                        key: key.clone(),
                        value: value.clone(),
                    })
                    .collect(),
                events.clone(),
            );
            preflight.admit_snapshot(&snapshot, stage)?;
        }
        let blob_lengths = blobs.into_iter().map(|(k, v)| (k, v.len())).collect();

        Ok(EmbeddedFlashLoadedState {
            json,
            blob_lengths,
            events,
            event_ids,
        })
    }
}
