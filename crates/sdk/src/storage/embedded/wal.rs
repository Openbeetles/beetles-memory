//! Binary Redo-WAL (`BMWF` + `BMWAL\x02`) and Compact Snapshot (`BMSNP\x02`) codec
//! with SHA-256 integrity verification and truncated-tail power-loss recovery.

use std::collections::BTreeMap;

use bm_core::{Error, Result};
use sha2::{Digest, Sha256};

use crate::storage::config::budget_error;
use crate::storage::types::MemoryStoreEvent;

pub(crate) const SNAPSHOT_FILE: &str = "snap.b";
pub(crate) const SNAPSHOT_STAGING_FILE: &str = "snap.t";
pub(crate) const WAL_LOG_FILE: &str = "wal.log";
pub(crate) const WAL_REPAIR_STAGE: &str = "embedded_wal_recovery";
pub(crate) const WAL_IDLE_CHECKPOINT_BYTES: usize = 64 * 1024;
pub(crate) const WAL_IDLE_CHECKPOINT_FRAMES: usize = 32;

const WAL_FRAME_MAGIC: &[u8; 4] = b"BMWF";
const WAL_MAGIC: &[u8; 6] = b"BMWAL\x02";
const SNAPSHOT_MAGIC: &[u8; 6] = b"BMSNP\x02";

const TAG_PUT_JSON: u8 = 0x01;
const TAG_DEL_JSON: u8 = 0x02;
const TAG_PUT_BLOB: u8 = 0x03;
const TAG_DEL_BLOB: u8 = 0x04;
const TAG_APPEND_EVENTS: u8 = 0x05;
const TAG_REPLACE_EVENTS: u8 = 0x06;

/// Authoritative map of live embedded blobs: `(namespace, key) -> (rel_path, byte_len)`.
pub(crate) type LiveBlobMap = BTreeMap<(String, String), (String, usize)>;

#[derive(Clone, Debug)]
pub(crate) enum EmbeddedRedoRecord {
    PutJson {
        namespace: String,
        key: String,
        raw_json: Vec<u8>,
    },
    DeleteJson {
        namespace: String,
        key: String,
    },
    PutBlob {
        namespace: String,
        key: String,
        rel_path: String,
        byte_len: usize,
    },
    DeleteBlob {
        namespace: String,
        key: String,
    },
    AppendEvents {
        prefix_len: usize,
        max_items: usize,
        events: Vec<MemoryStoreEvent>,
    },
    ReplaceEvents {
        events: Vec<MemoryStoreEvent>,
    },
}

#[derive(Clone, Debug)]
pub(crate) struct EmbeddedRedoWal {
    pub transaction_id: String,
    pub records: Vec<EmbeddedRedoRecord>,
}

pub(crate) struct WalStreamFrame {
    pub base_snapshot_epoch: u64,
    pub wal: EmbeddedRedoWal,
}

pub(crate) struct WalStreamReplay {
    pub frames: Vec<WalStreamFrame>,
    pub valid_bytes: usize,
    pub truncated_tail: bool,
}

fn push_u16(out: &mut Vec<u8>, len: usize) -> Result<()> {
    let v = u16::try_from(len).map_err(|_| budget_error("embedded WAL key exceeds u16"))?;
    out.extend_from_slice(&v.to_be_bytes());
    Ok(())
}

fn push_u32(out: &mut Vec<u8>, len: usize) -> Result<()> {
    let v = u32::try_from(len).map_err(|_| budget_error("embedded WAL payload exceeds u32"))?;
    out.extend_from_slice(&v.to_be_bytes());
    Ok(())
}

fn read_raw<'a>(
    buf: &'a [u8],
    pos: &mut usize,
    len: usize,
    stage: &'static str,
) -> Result<&'a [u8]> {
    let end = pos
        .checked_add(len)
        .ok_or_else(|| Error::config_code(stage, "length_overflow"))?;
    let slice = buf
        .get(*pos..end)
        .ok_or_else(|| Error::config_code(stage, "truncated_bytes"))?;
    *pos = end;
    Ok(slice)
}

fn read_u16(buf: &[u8], pos: &mut usize, stage: &'static str) -> Result<usize> {
    let s = read_raw(buf, pos, 2, stage)?;
    Ok(u16::from_be_bytes([s[0], s[1]]) as usize)
}

fn read_u32(buf: &[u8], pos: &mut usize, stage: &'static str) -> Result<usize> {
    let s = read_raw(buf, pos, 4, stage)?;
    Ok(u32::from_be_bytes([s[0], s[1], s[2], s[3]]) as usize)
}

fn read_utf8(buf: &[u8], pos: &mut usize, len: usize, stage: &'static str) -> Result<String> {
    let raw = read_raw(buf, pos, len, stage)?;
    core::str::from_utf8(raw)
        .map(str::to_owned)
        .map_err(|_| Error::config_code(stage, "invalid_utf8"))
}

fn encode_event_list(out: &mut Vec<u8>, events: &[MemoryStoreEvent]) -> Result<()> {
    push_u32(out, events.len())?;
    for event in events {
        let raw = serde_json::to_vec(event)
            .map_err(|e| Error::config(WAL_REPAIR_STAGE, e.to_string()))?;
        push_u32(out, raw.len())?;
        out.extend_from_slice(&raw);
    }
    Ok(())
}

fn decode_event_list(
    buf: &[u8],
    pos: &mut usize,
    stage: &'static str,
) -> Result<Vec<MemoryStoreEvent>> {
    let count = read_u32(buf, pos, stage)?;
    let mut out = Vec::with_capacity(count.min(256));
    for _ in 0..count {
        let len = read_u32(buf, pos, stage)?;
        let raw = read_raw(buf, pos, len, stage)?;
        let ev: MemoryStoreEvent = serde_json::from_slice(raw)
            .map_err(|_| Error::config_code(stage, "invalid_event_json"))?;
        out.push(ev);
    }
    Ok(out)
}

impl EmbeddedRedoWal {
    pub(crate) fn encode(&self) -> Result<Vec<u8>> {
        let mut out = Vec::with_capacity(128);
        out.extend_from_slice(WAL_MAGIC);
        push_u16(&mut out, self.transaction_id.len())?;
        out.extend_from_slice(self.transaction_id.as_bytes());
        push_u32(&mut out, self.records.len())?;
        for rec in &self.records {
            match rec {
                EmbeddedRedoRecord::PutJson {
                    namespace,
                    key,
                    raw_json,
                } => {
                    out.push(TAG_PUT_JSON);
                    push_u16(&mut out, namespace.len())?;
                    push_u16(&mut out, key.len())?;
                    push_u32(&mut out, raw_json.len())?;
                    out.extend_from_slice(namespace.as_bytes());
                    out.extend_from_slice(key.as_bytes());
                    out.extend_from_slice(raw_json);
                }
                EmbeddedRedoRecord::DeleteJson { namespace, key } => {
                    out.push(TAG_DEL_JSON);
                    push_u16(&mut out, namespace.len())?;
                    push_u16(&mut out, key.len())?;
                    out.extend_from_slice(namespace.as_bytes());
                    out.extend_from_slice(key.as_bytes());
                }
                EmbeddedRedoRecord::PutBlob {
                    namespace,
                    key,
                    rel_path,
                    byte_len,
                } => {
                    out.push(TAG_PUT_BLOB);
                    push_u16(&mut out, namespace.len())?;
                    push_u16(&mut out, key.len())?;
                    push_u16(&mut out, rel_path.len())?;
                    push_u32(&mut out, *byte_len)?;
                    out.extend_from_slice(namespace.as_bytes());
                    out.extend_from_slice(key.as_bytes());
                    out.extend_from_slice(rel_path.as_bytes());
                }
                EmbeddedRedoRecord::DeleteBlob { namespace, key } => {
                    out.push(TAG_DEL_BLOB);
                    push_u16(&mut out, namespace.len())?;
                    push_u16(&mut out, key.len())?;
                    out.extend_from_slice(namespace.as_bytes());
                    out.extend_from_slice(key.as_bytes());
                }
                EmbeddedRedoRecord::AppendEvents {
                    prefix_len,
                    max_items,
                    events,
                } => {
                    out.push(TAG_APPEND_EVENTS);
                    push_u32(&mut out, *prefix_len)?;
                    push_u32(&mut out, *max_items)?;
                    encode_event_list(&mut out, events)?;
                }
                EmbeddedRedoRecord::ReplaceEvents { events } => {
                    out.push(TAG_REPLACE_EVENTS);
                    encode_event_list(&mut out, events)?;
                }
            }
        }
        let digest: [u8; 32] = Sha256::digest(&out).into();
        out.extend_from_slice(&digest);
        Ok(out)
    }

    pub(crate) fn decode(raw: &[u8]) -> Result<Self> {
        if raw.len() < WAL_MAGIC.len() + 32 || &raw[..WAL_MAGIC.len()] != WAL_MAGIC {
            return Err(Error::config_code(WAL_REPAIR_STAGE, "invalid_wal_magic"));
        }
        let body_end = raw.len() - 32;
        let expected: [u8; 32] = Sha256::digest(&raw[..body_end]).into();
        if raw[body_end..] != expected {
            return Err(Error::config_code(WAL_REPAIR_STAGE, "wal_sha256_mismatch"));
        }
        let body = &raw[..body_end];
        let mut pos = WAL_MAGIC.len();
        let tx_len = read_u16(body, &mut pos, WAL_REPAIR_STAGE)?;
        let transaction_id = read_utf8(body, &mut pos, tx_len, WAL_REPAIR_STAGE)?;
        let rec_count = read_u32(body, &mut pos, WAL_REPAIR_STAGE)?;
        let mut records = Vec::with_capacity(rec_count.min(256));
        for _ in 0..rec_count {
            let tag = *read_raw(body, &mut pos, 1, WAL_REPAIR_STAGE)?
                .first()
                .ok_or_else(|| Error::config_code(WAL_REPAIR_STAGE, "truncated_wal_tag"))?;
            let rec = match tag {
                TAG_PUT_JSON => {
                    let ns_len = read_u16(body, &mut pos, WAL_REPAIR_STAGE)?;
                    let key_len = read_u16(body, &mut pos, WAL_REPAIR_STAGE)?;
                    let val_len = read_u32(body, &mut pos, WAL_REPAIR_STAGE)?;
                    EmbeddedRedoRecord::PutJson {
                        namespace: read_utf8(body, &mut pos, ns_len, WAL_REPAIR_STAGE)?,
                        key: read_utf8(body, &mut pos, key_len, WAL_REPAIR_STAGE)?,
                        raw_json: read_raw(body, &mut pos, val_len, WAL_REPAIR_STAGE)?.to_vec(),
                    }
                }
                TAG_DEL_JSON => {
                    let ns_len = read_u16(body, &mut pos, WAL_REPAIR_STAGE)?;
                    let key_len = read_u16(body, &mut pos, WAL_REPAIR_STAGE)?;
                    EmbeddedRedoRecord::DeleteJson {
                        namespace: read_utf8(body, &mut pos, ns_len, WAL_REPAIR_STAGE)?,
                        key: read_utf8(body, &mut pos, key_len, WAL_REPAIR_STAGE)?,
                    }
                }
                TAG_PUT_BLOB => {
                    let ns_len = read_u16(body, &mut pos, WAL_REPAIR_STAGE)?;
                    let key_len = read_u16(body, &mut pos, WAL_REPAIR_STAGE)?;
                    let rel_len = read_u16(body, &mut pos, WAL_REPAIR_STAGE)?;
                    let byte_len = read_u32(body, &mut pos, WAL_REPAIR_STAGE)?;
                    EmbeddedRedoRecord::PutBlob {
                        namespace: read_utf8(body, &mut pos, ns_len, WAL_REPAIR_STAGE)?,
                        key: read_utf8(body, &mut pos, key_len, WAL_REPAIR_STAGE)?,
                        rel_path: read_utf8(body, &mut pos, rel_len, WAL_REPAIR_STAGE)?,
                        byte_len,
                    }
                }
                TAG_DEL_BLOB => {
                    let ns_len = read_u16(body, &mut pos, WAL_REPAIR_STAGE)?;
                    let key_len = read_u16(body, &mut pos, WAL_REPAIR_STAGE)?;
                    EmbeddedRedoRecord::DeleteBlob {
                        namespace: read_utf8(body, &mut pos, ns_len, WAL_REPAIR_STAGE)?,
                        key: read_utf8(body, &mut pos, key_len, WAL_REPAIR_STAGE)?,
                    }
                }
                TAG_APPEND_EVENTS => EmbeddedRedoRecord::AppendEvents {
                    prefix_len: read_u32(body, &mut pos, WAL_REPAIR_STAGE)?,
                    max_items: read_u32(body, &mut pos, WAL_REPAIR_STAGE)?,
                    events: decode_event_list(body, &mut pos, WAL_REPAIR_STAGE)?,
                },
                TAG_REPLACE_EVENTS => EmbeddedRedoRecord::ReplaceEvents {
                    events: decode_event_list(body, &mut pos, WAL_REPAIR_STAGE)?,
                },
                _ => return Err(Error::config_code(WAL_REPAIR_STAGE, "unknown_wal_tag")),
            };
            records.push(rec);
        }
        if pos != body.len() {
            return Err(Error::config_code(WAL_REPAIR_STAGE, "trailing_wal_bytes"));
        }
        Ok(Self {
            transaction_id,
            records,
        })
    }
}

pub(crate) fn encode_wal_frame(base_snapshot_epoch: u64, wal: &EmbeddedRedoWal) -> Result<Vec<u8>> {
    let payload = wal.encode()?;
    let len =
        u32::try_from(payload.len()).map_err(|_| budget_error("embedded WAL frame exceeds u32"))?;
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
    push_u32(&mut out, json.len())?;
    for ((ns, key), raw_val) in json {
        push_u16(&mut out, ns.len())?;
        push_u16(&mut out, key.len())?;
        push_u32(&mut out, raw_val.len())?;
        out.extend_from_slice(ns.as_bytes());
        out.extend_from_slice(key.as_bytes());
        out.extend_from_slice(raw_val);
    }
    push_u32(&mut out, live_blobs.len())?;
    for ((ns, key), (rel, byte_len)) in live_blobs {
        push_u16(&mut out, ns.len())?;
        push_u16(&mut out, key.len())?;
        push_u16(&mut out, rel.len())?;
        push_u32(&mut out, *byte_len)?;
        out.extend_from_slice(ns.as_bytes());
        out.extend_from_slice(key.as_bytes());
        out.extend_from_slice(rel.as_bytes());
    }
    encode_event_list(&mut out, events)?;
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
    let epoch_raw = read_raw(body, &mut pos, 8, stage)?;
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
    let jcount = read_u32(body, &mut pos, stage)?;
    let mut json = BTreeMap::new();
    for _ in 0..jcount {
        let ns_len = read_u16(body, &mut pos, stage)?;
        let key_len = read_u16(body, &mut pos, stage)?;
        let val_len = read_u32(body, &mut pos, stage)?;
        let ns = read_utf8(body, &mut pos, ns_len, stage)?;
        let key = read_utf8(body, &mut pos, key_len, stage)?;
        let val = read_raw(body, &mut pos, val_len, stage)?.to_vec();
        json.insert((ns, key), val.into_boxed_slice());
    }
    let bcount = read_u32(body, &mut pos, stage)?;
    let mut live_blobs = BTreeMap::new();
    for _ in 0..bcount {
        let ns_len = read_u16(body, &mut pos, stage)?;
        let key_len = read_u16(body, &mut pos, stage)?;
        let rel_len = read_u16(body, &mut pos, stage)?;
        let byte_len = read_u32(body, &mut pos, stage)?;
        let ns = read_utf8(body, &mut pos, ns_len, stage)?;
        let key = read_utf8(body, &mut pos, key_len, stage)?;
        let rel = read_utf8(body, &mut pos, rel_len, stage)?;
        if live_blobs.insert((ns, key), (rel, byte_len)).is_some() {
            return Err(Error::config_code(stage, "duplicate_snapshot_blob_address"));
        }
    }
    let events = decode_event_list(body, &mut pos, stage)?;
    if pos != body.len() {
        return Err(Error::config_code(stage, "trailing_snapshot_bytes"));
    }
    Ok((snapshot_epoch, json, live_blobs, events))
}

pub(crate) fn apply_redo_records(
    json: &mut BTreeMap<(String, String), Box<[u8]>>,
    live_blobs: &mut LiveBlobMap,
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
            EmbeddedRedoRecord::PutBlob {
                namespace,
                key,
                rel_path,
                byte_len,
            } => {
                live_blobs.insert(
                    (namespace.clone(), key.clone()),
                    (rel_path.clone(), *byte_len),
                );
            }
            EmbeddedRedoRecord::DeleteBlob { namespace, key } => {
                live_blobs.remove(&(namespace.clone(), key.clone()));
            }
            EmbeddedRedoRecord::AppendEvents {
                prefix_len,
                max_items,
                events: appended,
            } => {
                events.truncate(*prefix_len);
                events.extend(appended.iter().cloned());
                if *max_items > 0 && events.len() > *max_items {
                    let drop_n = events.len() - *max_items;
                    events.drain(..drop_n);
                }
            }
            EmbeddedRedoRecord::ReplaceEvents { events: next } => {
                *events = next.clone();
            }
        }
    }
}
