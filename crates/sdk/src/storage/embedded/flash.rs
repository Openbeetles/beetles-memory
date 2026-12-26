//! Durable flash store (`mf.j`, `snap.b`, `wal.log`, content-addressed `b/<20hex>.b`).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use bm_core::{Error, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::storage::config::StoreCapacityBudget;
use crate::storage::embedded::storage_io::EmbeddedStorageIo;
use crate::storage::embedded::wal::{
    apply_redo_records, decode_compact_snapshot, decode_wal_stream, encode_compact_snapshot,
    encode_wal_frame, EmbeddedRedoWal, LiveBlobMap, SNAPSHOT_FILE, SNAPSHOT_STAGING_FILE,
    WAL_IDLE_CHECKPOINT_BYTES, WAL_IDLE_CHECKPOINT_FRAMES, WAL_LOG_FILE,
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

pub(crate) struct LoadedFlashState {
    pub snapshot_epoch: u64,
    pub json: BTreeMap<(String, String), Box<[u8]>>,
    pub live_blobs: LiveBlobMap,
    pub events: Vec<MemoryStoreEvent>,
    pub wal_frames: usize,
    pub wal_bytes: usize,
    pub recovered_truncated_tail: bool,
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
        io.ensure_dir("")?;
        io.ensure_dir(BLOB_DIR)?;
        let store = Self {
            io,
            fsync,
            capacity,
        };
        let state = store.load_or_initialize()?;
        Ok((store, state))
    }

    fn load_or_initialize(&self) -> Result<LoadedFlashState> {
        let max_manifest = 4096;
        match self.io.read_file_optional(MANIFEST_FILE, max_manifest)? {
            None => {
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
                Ok(LoadedFlashState {
                    snapshot_epoch: 0,
                    json: BTreeMap::new(),
                    live_blobs: BTreeMap::new(),
                    events: Vec::new(),
                    wal_frames: 0,
                    wal_bytes: 0,
                    recovered_truncated_tail: false,
                })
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
                let snap_limit = self.capacity.snapshot_max_bytes.max(256 * 1024);
                let (snapshot_epoch, mut json, mut live_blobs, mut events) =
                    match self.io.read_file_optional(SNAPSHOT_FILE, snap_limit)? {
                        Some(bytes) => decode_compact_snapshot(&bytes, FLASH_STAGE)?,
                        None => (0, BTreeMap::new(), BTreeMap::new(), Vec::new()),
                    };

                let mut wal_frames = 0usize;
                let mut wal_bytes = 0usize;
                let mut recovered_truncated_tail = false;

                if let Some(wal_raw) = self
                    .io
                    .read_file_optional(WAL_LOG_FILE, snap_limit.saturating_mul(2))?
                {
                    let replay = decode_wal_stream(&wal_raw)?;
                    recovered_truncated_tail = replay.truncated_tail;
                    for frame in &replay.frames {
                        if frame.base_snapshot_epoch == snapshot_epoch {
                            apply_redo_records(
                                &mut json,
                                &mut live_blobs,
                                &mut events,
                                &frame.wal.records,
                            );
                            wal_frames += 1;
                        }
                    }
                    wal_bytes = replay.valid_bytes;
                    if recovered_truncated_tail {
                        let next_epoch = snapshot_epoch.saturating_add(1);
                        self.write_snapshot_atomic(next_epoch, &json, &live_blobs, &events)?;
                        let _ = self.cleanup_after_snapshot(&live_blobs);
                        return Ok(LoadedFlashState {
                            snapshot_epoch: next_epoch,
                            json,
                            live_blobs,
                            events,
                            wal_frames: 0,
                            wal_bytes: 0,
                            recovered_truncated_tail: true,
                        });
                    }
                    if wal_frames == 0 && replay.valid_bytes > 0 {
                        self.io.remove_file_if_present(WAL_LOG_FILE)?;
                        wal_bytes = 0;
                    }
                }

                Ok(LoadedFlashState {
                    snapshot_epoch,
                    json,
                    live_blobs,
                    events,
                    wal_frames,
                    wal_bytes,
                    recovered_truncated_tail,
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

    pub(crate) fn append_wal(
        &self,
        base_snapshot_epoch: u64,
        wal: &EmbeddedRedoWal,
    ) -> Result<usize> {
        let frame = encode_wal_frame(base_snapshot_epoch, wal)?;
        let len = frame.len();
        self.io
            .append_file_durable(WAL_LOG_FILE, &frame, self.fsync)?;
        Ok(len)
    }

    pub(crate) fn should_checkpoint(wal_frames: usize, wal_bytes: usize) -> bool {
        wal_frames >= WAL_IDLE_CHECKPOINT_FRAMES || wal_bytes >= WAL_IDLE_CHECKPOINT_BYTES
    }

    /// Atomically persist the new snapshot epoch to `snap.b`. Callers MUST advance in-memory
    /// `snapshot_epoch` immediately once this succeeds, before invoking `cleanup_after_snapshot`.
    pub(crate) fn write_snapshot_atomic(
        &self,
        next_epoch: u64,
        json: &BTreeMap<(String, String), Box<[u8]>>,
        live_blobs: &LiveBlobMap,
        events: &[MemoryStoreEvent],
    ) -> Result<()> {
        let snap = encode_compact_snapshot(next_epoch, json, live_blobs, events)?;
        self.io
            .write_file_atomic(SNAPSHOT_STAGING_FILE, SNAPSHOT_FILE, &snap, self.fsync)?;
        Ok(())
    }

    /// Best-effort post-snapshot cleanup of obsolete `wal.log` and unreferenced blob files.
    pub(crate) fn cleanup_after_snapshot(&self, live_blobs: &LiveBlobMap) -> Result<()> {
        self.io.remove_file_if_present(WAL_LOG_FILE)?;
        self.gc_orphan_blobs(live_blobs)?;
        Ok(())
    }

    fn gc_orphan_blobs(&self, live_blobs: &LiveBlobMap) -> Result<()> {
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
