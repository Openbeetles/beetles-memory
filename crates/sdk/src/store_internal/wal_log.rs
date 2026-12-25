//! Append-only Log-Structured WAL (`wal.log`) and Compact Snapshot (`snap.b`) codec.
//!
//! Used by `EmbeddedFlashStore` (`not(target-esp)`).
//! Foreground commits perform a single sequential append (`BMWF` frame wrapping `BMWAL\x02`
//! with SHA-256 integrity). Idle maintenance compacts `wal.log` into `snap.b` (`BMSNP\x02`).

use std::collections::BTreeMap;

use bm_core::{Error, Result};
use sha2::{Digest, Sha256};

use crate::store_internal::embedded_wal::{EmbeddedRedoRecord, EmbeddedRedoWal, WAL_REPAIR_STAGE};
use crate::{store_budget_error, MemoryStoreEvent};

pub(crate) const SNAPSHOT_FILE: &str = "snap.b";
pub(crate) const SNAPSHOT_STAGING_FILE: &str = "snap.t";
pub(crate) const WAL_LOG_FILE: &str = "wal.log";
pub(crate) const WAL_IDLE_CHECKPOINT_BYTES: usize = 16 * 1024;
pub(crate) const WAL_IDLE_CHECKPOINT_FRAMES: usize = 16;

const WAL_FRAME_MAGIC: &[u8; 4] = b"BMWF";
const SNAPSHOT_MAGIC: &[u8; 6] = b"BMSNP\x02";

/// Authoritative map of live embedded blobs: `(namespace, key) -> (rel_path, byte_len)`.
pub(crate) type LiveBlobMap = BTreeMap<(String, String), (String, usize)>;

pub(crate) struct WalStreamFrame {
    pub base_snapshot_epoch: u64,
    pub wal: EmbeddedRedoWal,
}

pub(crate) struct WalStreamReplay {
    pub frames: Vec<WalStreamFrame>,
    pub valid_bytes: usize,
    pub truncated_tail: bool,
}

pub(crate) fn encode_wal_frame(base_snapshot_epoch: u64, wal: &EmbeddedRedoWal) -> Result<Vec<u8>> {
    let payload = wal.encode()?;
    let len = u32::try_from(payload.len())
        .map_err(|_| store_budget_error("embedded WAL frame exceeds u32"))?;
    let mut frame = Vec::with_capacity(16 + payload.len());
    frame.extend_from_slice(WAL_FRAME_MAGIC);
    frame.extend_from_slice(&base_snapshot_epoch.to_be_bytes());
    frame.extend_from_slice(&len.to_be_bytes());
    frame.extend_from_slice(&payload);
    Ok(frame)
}

pub(crate) fn decode_wal_stream(raw: &[u8]) -> Result<WalStreamReplay> {
    let mut frames = Vec::new();
    let mut pos = 0usize;
    while pos < raw.len() {
        let rem = raw.len() - pos;
        if rem < 4 {
            if raw[pos..] == WAL_FRAME_MAGIC[..rem] {
                return Ok(WalStreamReplay {
                    frames,
                    valid_bytes: pos,
                    truncated_tail: true,
                });
            }
            return Err(Error::config_code(
                WAL_REPAIR_STAGE,
                "invalid_wal_frame_magic",
            ));
        }
        if &raw[pos..pos + 4] != WAL_FRAME_MAGIC {
            return Err(Error::config_code(
                WAL_REPAIR_STAGE,
                "invalid_wal_frame_magic",
            ));
        }
        if rem < 16 {
            return Ok(WalStreamReplay {
                frames,
                valid_bytes: pos,
                truncated_tail: true,
            });
        }
        let base_snapshot_epoch = u64::from_be_bytes([
            raw[pos + 4],
            raw[pos + 5],
            raw[pos + 6],
            raw[pos + 7],
            raw[pos + 8],
            raw[pos + 9],
            raw[pos + 10],
            raw[pos + 11],
        ]);
        let len = u32::from_be_bytes([raw[pos + 12], raw[pos + 13], raw[pos + 14], raw[pos + 15]])
            as usize;
        if len == 0 {
            return Err(Error::config_code(WAL_REPAIR_STAGE, "empty_wal_frame"));
        }
        let Some(frame_end) = (pos + 16).checked_add(len) else {
            return Err(Error::config_code(WAL_REPAIR_STAGE, "wal_frame_overflow"));
        };
        if frame_end > raw.len() {
            return Ok(WalStreamReplay {
                frames,
                valid_bytes: pos,
                truncated_tail: true,
            });
        }
        let wal = EmbeddedRedoWal::decode(&raw[pos + 16..frame_end])?;
        frames.push(WalStreamFrame {
            base_snapshot_epoch,
            wal,
        });
        pos = frame_end;
    }
    Ok(WalStreamReplay {
        frames,
        valid_bytes: pos,
        truncated_tail: false,
    })
}

pub(crate) fn encode_compact_snapshot(
    snapshot_epoch: u64,
    json: &BTreeMap<(String, String), Box<[u8]>>,
    live_blobs: &LiveBlobMap,
    events: &[MemoryStoreEvent],
) -> Result<Vec<u8>> {
    let mut out =
        Vec::with_capacity(256 + json.len() * 64 + live_blobs.len() * 64 + events.len() * 96);
    out.extend_from_slice(SNAPSHOT_MAGIC);
    out.extend_from_slice(&snapshot_epoch.to_be_bytes());
    let jcount = u32::try_from(json.len())
        .map_err(|_| store_budget_error("snapshot json count exceeds u32"))?;
    out.extend_from_slice(&jcount.to_be_bytes());
    for ((ns, key), raw_val) in json {
        let ns_len = u16::try_from(ns.len())
            .map_err(|_| store_budget_error("snapshot namespace exceeds u16"))?;
        let key_len =
            u16::try_from(key.len()).map_err(|_| store_budget_error("snapshot key exceeds u16"))?;
        let val_len = u32::try_from(raw_val.len())
            .map_err(|_| store_budget_error("snapshot value exceeds u32"))?;
        out.extend_from_slice(&ns_len.to_be_bytes());
        out.extend_from_slice(&key_len.to_be_bytes());
        out.extend_from_slice(&val_len.to_be_bytes());
        out.extend_from_slice(ns.as_bytes());
        out.extend_from_slice(key.as_bytes());
        out.extend_from_slice(raw_val);
    }
    let bcount = u32::try_from(live_blobs.len())
        .map_err(|_| store_budget_error("snapshot blob count exceeds u32"))?;
    out.extend_from_slice(&bcount.to_be_bytes());
    for ((ns, key), (rel, byte_len)) in live_blobs {
        let ns_len = u16::try_from(ns.len())
            .map_err(|_| store_budget_error("snapshot blob namespace exceeds u16"))?;
        let key_len = u16::try_from(key.len())
            .map_err(|_| store_budget_error("snapshot blob key exceeds u16"))?;
        let rel_len = u16::try_from(rel.len())
            .map_err(|_| store_budget_error("snapshot blob rel path exceeds u16"))?;
        let blen = u32::try_from(*byte_len)
            .map_err(|_| store_budget_error("snapshot blob byte length exceeds u32"))?;
        out.extend_from_slice(&ns_len.to_be_bytes());
        out.extend_from_slice(&key_len.to_be_bytes());
        out.extend_from_slice(&rel_len.to_be_bytes());
        out.extend_from_slice(&blen.to_be_bytes());
        out.extend_from_slice(ns.as_bytes());
        out.extend_from_slice(key.as_bytes());
        out.extend_from_slice(rel.as_bytes());
    }
    let ecount = u32::try_from(events.len())
        .map_err(|_| store_budget_error("snapshot event count exceeds u32"))?;
    out.extend_from_slice(&ecount.to_be_bytes());
    for ev in events {
        let raw_ev = bm_core::compact_runtime::json::to_vec(ev)
            .map_err(|e| Error::config("embedded_snapshot_encode", e.to_string()))?;
        let ev_len = u32::try_from(raw_ev.len())
            .map_err(|_| store_budget_error("snapshot event exceeds u32"))?;
        out.extend_from_slice(&ev_len.to_be_bytes());
        out.extend_from_slice(&raw_ev);
    }
    let digest: [u8; 32] = Sha256::digest(&out).into();
    out.extend_from_slice(&digest);
    Ok(out)
}

pub(crate) fn decode_compact_snapshot(
    raw: &[u8],
    stage: &'static str,
) -> Result<(
    u64,
    BTreeMap<(String, String), Box<[u8]>>,
    LiveBlobMap,
    Vec<MemoryStoreEvent>,
)> {
    if raw.len() < SNAPSHOT_MAGIC.len() + 8 + 44 || &raw[..SNAPSHOT_MAGIC.len()] != SNAPSHOT_MAGIC {
        return Err(Error::config_code(stage, "invalid_snapshot_magic"));
    }
    let body_end = raw.len() - 32;
    let expected: [u8; 32] = Sha256::digest(&raw[..body_end]).into();
    if raw[body_end..] != expected {
        return Err(Error::config_code(stage, "snapshot_sha256_mismatch"));
    }
    let body = &raw[..body_end];
    let mut pos = SNAPSHOT_MAGIC.len();
    let epoch_raw = read_raw_slice(body, &mut pos, 8, stage)?;
    let snapshot_epoch = u64::from_be_bytes([
        epoch_raw[0],
        epoch_raw[1],
        epoch_raw[2],
        epoch_raw[3],
        epoch_raw[4],
        epoch_raw[5],
        epoch_raw[6],
        epoch_raw[7],
    ]);
    let jcount = read_u32_be(body, &mut pos, stage)?;
    let mut json = BTreeMap::new();
    for _ in 0..jcount {
        let ns_len = read_u16_be(body, &mut pos, stage)?;
        let key_len = read_u16_be(body, &mut pos, stage)?;
        let val_len = read_u32_be(body, &mut pos, stage)?;
        let ns = read_utf8_slice(body, &mut pos, ns_len, stage)?;
        let key = read_utf8_slice(body, &mut pos, key_len, stage)?;
        let val = read_raw_slice(body, &mut pos, val_len, stage)?.to_vec();
        json.insert((ns, key), val.into_boxed_slice());
    }
    let bcount = read_u32_be(body, &mut pos, stage)?;
    let mut live_blobs = BTreeMap::new();
    for _ in 0..bcount {
        let ns_len = read_u16_be(body, &mut pos, stage)?;
        let key_len = read_u16_be(body, &mut pos, stage)?;
        let rel_len = read_u16_be(body, &mut pos, stage)?;
        let byte_len = read_u32_be(body, &mut pos, stage)?;
        let ns = read_utf8_slice(body, &mut pos, ns_len, stage)?;
        let key = read_utf8_slice(body, &mut pos, key_len, stage)?;
        let rel = read_utf8_slice(body, &mut pos, rel_len, stage)?;
        if live_blobs.insert((ns, key), (rel, byte_len)).is_some() {
            return Err(Error::config_code(stage, "duplicate_snapshot_blob_address"));
        }
    }
    let ecount = read_u32_be(body, &mut pos, stage)?;
    let mut events = Vec::with_capacity(ecount.min(256));
    for _ in 0..ecount {
        let ev_len = read_u32_be(body, &mut pos, stage)?;
        let ev_raw = read_raw_slice(body, &mut pos, ev_len, stage)?;
        let ev: MemoryStoreEvent = bm_core::compact_runtime::json::from_slice(ev_raw)
            .map_err(|_| Error::config_code(stage, "invalid_snapshot_event_json"))?;
        events.push(ev);
    }
    if pos != body.len() {
        return Err(Error::config_code(stage, "trailing_snapshot_bytes"));
    }
    Ok((snapshot_epoch, json, live_blobs, events))
}

pub(crate) fn apply_redo_to_ram(
    json: &mut BTreeMap<(String, String), Box<[u8]>>,
    events: &mut Vec<MemoryStoreEvent>,
    records: &[EmbeddedRedoRecord],
) {
    for rec in records {
        match rec {
            EmbeddedRedoRecord::PutJson {
                namespace,
                key,
                raw_json,
            } => {
                json.insert(
                    (namespace.clone(), key.clone()),
                    raw_json.clone().into_boxed_slice(),
                );
            }
            EmbeddedRedoRecord::DeleteJson { namespace, key } => {
                json.remove(&(namespace.clone(), key.clone()));
            }
            EmbeddedRedoRecord::AppendEvents {
                prefix_len,
                max_items,
                events: appended,
            } => {
                events.truncate(*prefix_len);
                events.extend(appended.iter().cloned());
                while events.len() > *max_items && *max_items > 0 {
                    events.remove(0);
                }
            }
            EmbeddedRedoRecord::ReplaceEvents { events: next } => {
                *events = next.clone();
            }
            EmbeddedRedoRecord::PutBlob { .. } | EmbeddedRedoRecord::DeleteBlob { .. } => {}
        }
    }
}

fn read_u16_be(buf: &[u8], pos: &mut usize, stage: &'static str) -> Result<usize> {
    let s = read_raw_slice(buf, pos, 2, stage)?;
    Ok(u16::from_be_bytes([s[0], s[1]]) as usize)
}

fn read_u32_be(buf: &[u8], pos: &mut usize, stage: &'static str) -> Result<usize> {
    let s = read_raw_slice(buf, pos, 4, stage)?;
    Ok(u32::from_be_bytes([s[0], s[1], s[2], s[3]]) as usize)
}

fn read_raw_slice<'a>(
    buf: &'a [u8],
    pos: &mut usize,
    len: usize,
    stage: &'static str,
) -> Result<&'a [u8]> {
    let end = pos
        .checked_add(len)
        .ok_or_else(|| Error::config_code(stage, "snapshot_length_overflow"))?;
    let s = buf
        .get(*pos..end)
        .ok_or_else(|| Error::config_code(stage, "truncated_snapshot_bytes"))?;
    *pos = end;
    Ok(s)
}

fn read_utf8_slice(buf: &[u8], pos: &mut usize, len: usize, stage: &'static str) -> Result<String> {
    let raw = read_raw_slice(buf, pos, len, stage)?;
    core::str::from_utf8(raw)
        .map(str::to_owned)
        .map_err(|_| Error::config_code(stage, "invalid_snapshot_utf8"))
}
