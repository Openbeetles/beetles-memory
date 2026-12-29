//! Durable flash store (`mf.j`, `snap.b`, `wal.log`, content-addressed `b/<20hex>.b`).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use bm_core::{Error, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::storage::config::{budget_error, StoreCapacityBudget};
use crate::storage::embedded::storage_io::EmbeddedStorageIo;
use crate::storage::embedded::wal::{
    apply_redo_records, decode_compact_snapshot, decode_wal_stream, encode_compact_snapshot,
    encode_wal_frame, EmbeddedRedoRecord, EmbeddedRedoWal, LiveBlobMap, SNAPSHOT_FILE,
    SNAPSHOT_STAGING_FILE, WAL_IDLE_CHECKPOINT_BYTES, WAL_IDLE_CHECKPOINT_FRAMES, WAL_LOG_FILE,
};
use crate::storage::schema::{STORE_SCHEMA_ID, STORE_SCHEMA_VERSION};
use crate::storage::types::MemoryStoreEvent;

const MANIFEST_FILE: &str = "mf.j";
const MANIFEST_STAGING_FILE: &str = "mf.t";
const BLOB_DIR: &str = "b";
const BLOB_STAGING_FILE: &str = "b/t.b";
const BLOB_MAGIC: &[u8; 6] = b"BMBL\x01\x00";
const FLASH_STAGE: &str = "embedded_flash_store";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FlashManifest {
    schema_id: String,
    schema_version: u32,
}

#[derive(Default)]
pub(crate) struct LoadedFlashState {
    pub snapshot_epoch: u64,
    pub wal_frames: usize,
    pub wal_bytes: usize,
    pub json: BTreeMap<(String, String), Box<[u8]>>,
    pub live_blobs: LiveBlobMap,
    pub events: Vec<MemoryStoreEvent>,
    pub repair_findings: Vec<String>,
}

pub(crate) struct FlashDurabilityState<'a> {
    pub snapshot_epoch: &'a mut u64,
    pub wal_frames: &'a mut usize,
    pub wal_bytes: &'a mut usize,
    pub json: &'a mut BTreeMap<(String, String), Box<[u8]>>,
    pub live_blobs: &'a mut LiveBlobMap,
    pub events: &'a mut Vec<MemoryStoreEvent>,
}

enum FlashCommitMode {
    WalAppend,
    SnapshotCommit,
}

pub(crate) struct EmbeddedFlashStore {
    io: Arc<dyn EmbeddedStorageIo + Send + Sync>,
    fsync: bool,
    capacity: StoreCapacityBudget,
}

impl EmbeddedFlashStore {
    pub(crate) fn open(
        io: Arc<dyn EmbeddedStorageIo + Send + Sync>,
        fsync: bool,
        capacity: StoreCapacityBudget,
    ) -> Result<(Self, LoadedFlashState)> {
        let store = Self {
            io,
            fsync,
            capacity,
        };
        let state = store.load_or_initialize()?;
        Ok((store, state))
    }

    fn load_or_initialize(&self) -> Result<LoadedFlashState> {
        match self.io.read_file_optional(MANIFEST_FILE, 4096)? {
            None => {
                self.io.ensure_dir("")?;
                self.io.ensure_dir(BLOB_DIR)?;
                self.io.remove_file_if_present(MANIFEST_STAGING_FILE)?;
                self.io.remove_file_if_present(SNAPSHOT_STAGING_FILE)?;
                let manifest = FlashManifest {
                    schema_id: STORE_SCHEMA_ID.to_string(),
                    schema_version: STORE_SCHEMA_VERSION,
                };
                let bytes = serde_json::to_vec(&manifest)
                    .map_err(|e| Error::config(FLASH_STAGE, e.to_string()))?;
                self.io.write_file_atomic(
                    MANIFEST_STAGING_FILE,
                    MANIFEST_FILE,
                    &bytes,
                    self.fsync,
                )?;
                let snap = encode_compact_snapshot(0, &BTreeMap::new(), &BTreeMap::new(), &[])?;
                self.io.write_file_atomic(
                    SNAPSHOT_STAGING_FILE,
                    SNAPSHOT_FILE,
                    &snap,
                    self.fsync,
                )?;
                Ok(LoadedFlashState::default())
            }
            Some(raw) => {
                let manifest: FlashManifest = serde_json::from_slice(&raw)
                    .map_err(|_| Error::config_code(FLASH_STAGE, "invalid_flash_manifest"))?;
                if manifest.schema_id != STORE_SCHEMA_ID
                    || manifest.schema_version != STORE_SCHEMA_VERSION
                {
                    return Err(Error::config_code(
                        FLASH_STAGE,
                        "unsupported_store_schema_version",
                    ));
                }
                self.io.ensure_dir("")?;
                self.io.ensure_dir(BLOB_DIR)?;
                let mut repair_findings = Vec::new();
                if self.io.file_exists(SNAPSHOT_STAGING_FILE)? {
                    repair_findings.push("discarded_incomplete_staging_snapshot".to_string());
                }
                self.io.remove_file_if_present(MANIFEST_STAGING_FILE)?;
                self.io.remove_file_if_present(SNAPSHOT_STAGING_FILE)?;
                let (mut snapshot_epoch, mut json, mut live_blobs, mut events) = match self
                    .io
                    .read_file_optional(SNAPSHOT_FILE, self.snap_limit())?
                {
                    Some(bytes) => decode_compact_snapshot(&bytes, FLASH_STAGE)?,
                    None => (0, BTreeMap::new(), BTreeMap::new(), Vec::new()),
                };

                let mut wal_frames = 0usize;
                let mut wal_bytes = 0usize;

                if let Some(wal_raw) = self
                    .io
                    .read_file_optional(WAL_LOG_FILE, self.wal_read_limit())?
                {
                    let replay = decode_wal_stream(&wal_raw)?;
                    wal_bytes = replay.valid_bytes;
                    let mut stale_wal = false;
                    for frame in &replay.frames {
                        if frame.base_snapshot_epoch > snapshot_epoch {
                            return Err(Error::config_code(
                                FLASH_STAGE,
                                "wal_snapshot_epoch_mismatch",
                            ));
                        }
                        if frame.base_snapshot_epoch < snapshot_epoch {
                            stale_wal = true;
                            continue;
                        }
                        apply_redo_records(
                            &mut json,
                            &mut live_blobs,
                            &mut events,
                            &frame.wal.records,
                        );
                        wal_frames += 1;
                    }
                    if stale_wal {
                        repair_findings
                            .push("discarded_stale_wal_after_snapshot_switch".to_string());
                    }
                    if replay.truncated_tail || (stale_wal && wal_frames > 0) {
                        if replay.truncated_tail {
                            repair_findings
                                .push("recovered_truncated_embedded_wal_tail".to_string());
                        }
                        snapshot_epoch = snapshot_epoch.saturating_add(1);
                        let snap = self.encode_bounded_snapshot(
                            snapshot_epoch,
                            &json,
                            &live_blobs,
                            &events,
                        )?;
                        self.io.write_file_atomic(
                            SNAPSHOT_STAGING_FILE,
                            SNAPSHOT_FILE,
                            &snap,
                            self.fsync,
                        )?;
                        let _ = self.cleanup_after_snapshot(&live_blobs);
                        wal_frames = 0;
                        wal_bytes = 0;
                    } else if wal_frames == 0 && (replay.valid_bytes > 0 || stale_wal) {
                        self.io.remove_file_if_present(WAL_LOG_FILE)?;
                        wal_bytes = 0;
                    }
                }

                Ok(LoadedFlashState {
                    snapshot_epoch,
                    wal_frames,
                    wal_bytes,
                    json,
                    live_blobs,
                    events,
                    repair_findings,
                })
            }
        }
    }

    fn blob_address(namespace: &str, key: &str, bytes: &[u8]) -> (String, [u8; 32]) {
        let content_sha: [u8; 32] = Sha256::digest(bytes).into();
        let mut h = Sha256::new();
        h.update(b"blob_v2\0");
        h.update(namespace.as_bytes());
        h.update([0]);
        h.update(key.as_bytes());
        h.update([0]);
        h.update(content_sha);
        let addr: [u8; 32] = h.finalize().into();
        let mut name = String::with_capacity(24);
        name.push_str("b/");
        for byte in &addr[..10] {
            use std::fmt::Write as _;
            let _ = write!(&mut name, "{byte:02x}");
        }
        name.push_str(".b");
        (name, content_sha)
    }

    pub(crate) fn write_blob(
        &self,
        namespace: &str,
        key: &str,
        bytes: &[u8],
    ) -> Result<(String, [u8; 32])> {
        let (name, content_sha) = Self::blob_address(namespace, key, bytes);

        let mut frame = Vec::with_capacity(BLOB_MAGIC.len() + 4 + bytes.len());
        frame.extend_from_slice(BLOB_MAGIC);
        let len = u32::try_from(bytes.len())
            .map_err(|_| Error::config(FLASH_STAGE, "blob length exceeds u32"))?;
        frame.extend_from_slice(&len.to_be_bytes());
        frame.extend_from_slice(bytes);

        self.io
            .write_file_atomic(BLOB_STAGING_FILE, &name, &frame, self.fsync)?;
        Ok((name, content_sha))
    }

    pub(crate) fn read_blob(
        &self,
        namespace: &str,
        key: &str,
        rel_path: &str,
    ) -> Result<Option<Vec<u8>>> {
        let max_bytes = self.capacity.blob_max_bytes.saturating_add(64);
        let Some(raw) = self.io.read_file_optional(rel_path, max_bytes)? else {
            return Ok(None);
        };
        if raw.len() < BLOB_MAGIC.len() + 4 || &raw[..BLOB_MAGIC.len()] != BLOB_MAGIC {
            return Err(Error::config_code(FLASH_STAGE, "invalid_blob_magic"));
        }
        let expected_len = u32::from_be_bytes([raw[6], raw[7], raw[8], raw[9]]) as usize;
        let payload = &raw[10..];
        if payload.len() != expected_len {
            return Err(Error::config_code(FLASH_STAGE, "truncated_blob_payload"));
        }
        let (expected_path, _) = Self::blob_address(namespace, key, payload);
        if expected_path != rel_path {
            return Err(Error::config_code(FLASH_STAGE, "blob_address_mismatch"));
        }
        Ok(Some(payload.to_vec()))
    }

    pub(crate) fn snap_limit(&self) -> usize {
        self.capacity.snapshot_max_bytes.max(256 * 1024)
    }

    pub(crate) fn wal_read_limit(&self) -> usize {
        self.snap_limit().saturating_mul(2)
    }

    pub(crate) fn should_checkpoint(wal_frames: usize, wal_bytes: usize) -> bool {
        wal_frames >= WAL_IDLE_CHECKPOINT_FRAMES
            || (wal_frames >= 2 && wal_bytes >= WAL_IDLE_CHECKPOINT_BYTES)
    }

    fn write_staged_blobs(&self, staged_blobs: &[(String, String, Vec<u8>)]) -> Result<()> {
        for (ns, k, bytes) in staged_blobs {
            self.write_blob(ns, k, bytes)?;
        }
        Ok(())
    }

    pub(crate) fn commit_snapshot_replacement(
        &self,
        snapshot_epoch: &mut u64,
        wal_frames: &mut usize,
        wal_bytes: &mut usize,
        json: &BTreeMap<(String, String), Box<[u8]>>,
        staged_blobs: &[(String, String, Vec<u8>)],
        events: &[MemoryStoreEvent],
    ) -> Result<LiveBlobMap> {
        let mut live_blobs = BTreeMap::new();
        for (ns, k, bytes) in staged_blobs {
            live_blobs.insert(
                (ns.clone(), k.clone()),
                (Self::blob_address(ns, k, bytes).0, bytes.len()),
            );
        }
        let next_epoch = snapshot_epoch.saturating_add(1);
        let snap = self.encode_bounded_snapshot(next_epoch, json, &live_blobs, events)?;
        self.write_staged_blobs(staged_blobs)?;
        self.io
            .write_file_atomic(SNAPSHOT_STAGING_FILE, SNAPSHOT_FILE, &snap, self.fsync)?;
        *snapshot_epoch = next_epoch;
        *wal_frames = 0;
        *wal_bytes = 0;
        let _ = self.cleanup_after_snapshot(&live_blobs);
        Ok(live_blobs)
    }

    /// Converged 2-state durability transition (`WalAppend` or `SnapshotCommit`):
    /// 1. Validates projected post-commit snapshot `<= snap_limit()` before any disk write across
    ///    both modes, ensuring truncated-tail crash recovery and future deletes never wedge.
    /// 2. Bounds `wal.log <= wal_read_limit()` and clears stale `wal.log` when `wal_frames == 0`.
    /// 3. In `SnapshotCommit`, writes staged blobs before atomic `snap.b` replacement and runs
    ///    `cleanup_after_snapshot` against post-commit `live_blobs` so in-flight blobs are kept.
    pub(crate) fn persist_and_apply_commit(
        &self,
        tx_id: &str,
        staged_blobs: &[(String, String, Vec<u8>)],
        records: &mut Vec<EmbeddedRedoRecord>,
        state: &mut FlashDurabilityState<'_>,
    ) -> Result<()> {
        for (namespace, key, bytes) in staged_blobs {
            let (rel_path, _) = Self::blob_address(namespace, key, bytes);
            records.push(EmbeddedRedoRecord::PutBlob {
                namespace: namespace.clone(),
                key: key.clone(),
                rel_path,
                byte_len: bytes.len(),
            });
        }
        let (mut nj, mut nb, mut ne) = (
            state.json.clone(),
            state.live_blobs.clone(),
            state.events.clone(),
        );
        apply_redo_records(&mut nj, &mut nb, &mut ne, records);
        let next_epoch = state.snapshot_epoch.saturating_add(1);
        let snap = self.encode_bounded_snapshot(next_epoch, &nj, &nb, &ne)?;

        let wal = EmbeddedRedoWal {
            transaction_id: tx_id.to_string(),
            records: records.clone(),
        };
        let frame = encode_wal_frame(*state.snapshot_epoch, &wal)?;
        let next_wal_frames = state.wal_frames.saturating_add(1);
        let next_wal_bytes = state.wal_bytes.saturating_add(frame.len());
        let mode = if frame.len() > self.wal_read_limit()
            || next_wal_bytes > self.wal_read_limit()
            || Self::should_checkpoint(next_wal_frames, next_wal_bytes)
        {
            FlashCommitMode::SnapshotCommit
        } else {
            FlashCommitMode::WalAppend
        };

        match mode {
            FlashCommitMode::SnapshotCommit => {
                self.write_staged_blobs(staged_blobs)?;
                self.io.write_file_atomic(
                    SNAPSHOT_STAGING_FILE,
                    SNAPSHOT_FILE,
                    &snap,
                    self.fsync,
                )?;
                *state.snapshot_epoch = next_epoch;
                *state.wal_frames = 0;
                *state.wal_bytes = 0;
                *state.json = nj;
                *state.live_blobs = nb;
                *state.events = ne;
                let _ = self.cleanup_after_snapshot(state.live_blobs);
            }
            FlashCommitMode::WalAppend => {
                if *state.wal_frames == 0 {
                    self.io.remove_file_if_present(WAL_LOG_FILE)?;
                }
                self.write_staged_blobs(staged_blobs)?;
                self.io
                    .append_file_durable(WAL_LOG_FILE, &frame, self.fsync)?;
                *state.wal_frames = next_wal_frames;
                *state.wal_bytes = next_wal_bytes;
                *state.json = nj;
                *state.live_blobs = nb;
                *state.events = ne;
            }
        }
        Ok(())
    }

    fn encode_bounded_snapshot(
        &self,
        next_epoch: u64,
        json: &BTreeMap<(String, String), Box<[u8]>>,
        live_blobs: &LiveBlobMap,
        events: &[MemoryStoreEvent],
    ) -> Result<Vec<u8>> {
        let snap = encode_compact_snapshot(next_epoch, json, live_blobs, events)?;
        if snap.len() > self.snap_limit() {
            return Err(budget_error(format!(
                "embedded snapshot bytes {} exceed {}",
                snap.len(),
                self.snap_limit()
            )));
        }
        Ok(snap)
    }

    /// Best-effort post-snapshot cleanup of obsolete `wal.log` and unreferenced blob files.
    pub(crate) fn cleanup_after_snapshot(&self, live_blobs: &LiveBlobMap) -> Result<()> {
        self.io.remove_file_if_present(WAL_LOG_FILE)?;
        let live_names: BTreeSet<&str> = live_blobs
            .values()
            .filter_map(|(rel, _)| rel.strip_prefix("b/"))
            .collect();
        for file_name in self.io.list_files_optional(BLOB_DIR)? {
            if file_name == "t.b" || !live_names.contains(file_name.as_str()) {
                self.io.remove_file_if_present(&format!("b/{file_name}"))?;
            }
        }
        Ok(())
    }
}
