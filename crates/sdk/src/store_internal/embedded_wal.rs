//! Atomic Binary Redo-WAL (`BMWAL\x02`) for `EmbeddedFlashStore`.
//!
//! Crash-safety protocol on LittleFS / POSIX filesystems:
//! 1. Write complete header + length-prefixed Redo records + 32-byte SHA-256 trailer to `wal.t`.
//! 2. `sync_all()` on `wal.t`. (Power loss before/during step 1-2 leaves target files untouched;
//!    `open()` safely deletes incomplete `wal.t` without bricking.)
//! 3. Atomically `fs::rename("wal.t", "wal.b")`. Once `wal.b` exists, the transaction is committed.
//! 4. Idempotently apply Redo records to `.j` / `.b` / `ev.jl`, then remove `wal.b`.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;

use bm_core::{Error, Result};
use sha2::{Digest, Sha256};

use crate::{store_budget_error, MemoryStoreEvent};

pub(crate) const STAGING_WAL_FILE: &str = "wal.t";
pub(crate) const COMMITTED_WAL_FILE: &str = "wal.b";
pub(crate) const WAL_REPAIR_STAGE: &str = "memory_write_transaction_repair_required";
const WAL_MAGIC: &[u8; 6] = b"BMWAL\x02";

const TAG_PUT_JSON: u8 = 0x01;
const TAG_DEL_JSON: u8 = 0x02;
const TAG_PUT_BLOB: u8 = 0x03;
const TAG_DEL_BLOB: u8 = 0x04;
const TAG_APPEND_EVENTS: u8 = 0x05;
const TAG_REPLACE_EVENTS: u8 = 0x06;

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
        bytes: Vec<u8>,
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

fn push_u16(out: &mut Vec<u8>, len: usize) -> Result<()> {
    let v = u16::try_from(len).map_err(|_| store_budget_error("embedded WAL key exceeds u16"))?;
    out.extend_from_slice(&v.to_be_bytes());
    Ok(())
}

fn push_u32(out: &mut Vec<u8>, len: usize) -> Result<()> {
    let v =
        u32::try_from(len).map_err(|_| store_budget_error("embedded WAL payload exceeds u32"))?;
    out.extend_from_slice(&v.to_be_bytes());
    Ok(())
}

fn read_u16(buf: &[u8], pos: &mut usize) -> Result<usize> {
    let end = pos.saturating_add(2);
    let s = buf
        .get(*pos..end)
        .ok_or_else(|| Error::config_code(WAL_REPAIR_STAGE, "truncated_wal_u16"))?;
    *pos = end;
    Ok(u16::from_be_bytes([s[0], s[1]]) as usize)
}

fn read_u32(buf: &[u8], pos: &mut usize) -> Result<usize> {
    let end = pos.saturating_add(4);
    let s = buf
        .get(*pos..end)
        .ok_or_else(|| Error::config_code(WAL_REPAIR_STAGE, "truncated_wal_u32"))?;
    *pos = end;
    Ok(u32::from_be_bytes([s[0], s[1], s[2], s[3]]) as usize)
}

fn read_bytes<'a>(buf: &'a [u8], pos: &mut usize, len: usize) -> Result<&'a [u8]> {
    let end = pos
        .checked_add(len)
        .ok_or_else(|| Error::config_code(WAL_REPAIR_STAGE, "wal_length_overflow"))?;
    let s = buf
        .get(*pos..end)
        .ok_or_else(|| Error::config_code(WAL_REPAIR_STAGE, "truncated_wal_bytes"))?;
    *pos = end;
    Ok(s)
}

fn read_utf8(buf: &[u8], pos: &mut usize, len: usize) -> Result<String> {
    let raw = read_bytes(buf, pos, len)?;
    core::str::from_utf8(raw)
        .map(str::to_owned)
        .map_err(|_| Error::config_code(WAL_REPAIR_STAGE, "invalid_wal_utf8"))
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
                    bytes,
                } => {
                    out.push(TAG_PUT_BLOB);
                    push_u16(&mut out, namespace.len())?;
                    push_u16(&mut out, key.len())?;
                    push_u32(&mut out, bytes.len())?;
                    out.extend_from_slice(namespace.as_bytes());
                    out.extend_from_slice(key.as_bytes());
                    out.extend_from_slice(bytes);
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
}

fn encode_event_list(out: &mut Vec<u8>, events: &[MemoryStoreEvent]) -> Result<()> {
    push_u32(out, events.len())?;
    for event in events {
        let raw = bm_core::compact_runtime::json::to_vec(event)
            .map_err(|e| Error::config("memory_write_transaction", e.to_string()))?;
        push_u32(out, raw.len())?;
        out.extend_from_slice(&raw);
    }
    Ok(())
}

fn decode_event_list(buf: &[u8], pos: &mut usize) -> Result<Vec<MemoryStoreEvent>> {
    let count = read_u32(buf, pos)?;
    let mut out = Vec::with_capacity(count.min(256));
    for _ in 0..count {
        let len = read_u32(buf, pos)?;
        let raw = read_bytes(buf, pos, len)?;
        let ev: MemoryStoreEvent = bm_core::compact_runtime::json::from_slice(raw)
            .map_err(|_| Error::config_code(WAL_REPAIR_STAGE, "invalid_wal_event_json"))?;
        out.push(ev);
    }
    Ok(out)
}

impl EmbeddedRedoWal {
    pub(crate) fn decode(raw: &[u8]) -> Result<Self> {
        if raw.len() < WAL_MAGIC.len() + 32 || &raw[..WAL_MAGIC.len()] != WAL_MAGIC {
            return Err(Error::config_code(WAL_REPAIR_STAGE, "invalid_wal_magic"));
        }
        let body_end = raw.len() - 32;
        let expected_digest: [u8; 32] = Sha256::digest(&raw[..body_end]).into();
        if raw[body_end..] != expected_digest {
            return Err(Error::config_code(WAL_REPAIR_STAGE, "wal_sha256_mismatch"));
        }
        let body = &raw[..body_end];
        let mut pos = WAL_MAGIC.len();
        let tx_len = read_u16(body, &mut pos)?;
        let transaction_id = read_utf8(body, &mut pos, tx_len)?;
        let rec_count = read_u32(body, &mut pos)?;
        let mut records = Vec::with_capacity(rec_count.min(256));
        for _ in 0..rec_count {
            let tag = *body
                .get(pos)
                .ok_or_else(|| Error::config_code(WAL_REPAIR_STAGE, "truncated_wal_tag"))?;
            pos += 1;
            let rec = match tag {
                TAG_PUT_JSON => {
                    let ns_len = read_u16(body, &mut pos)?;
                    let key_len = read_u16(body, &mut pos)?;
                    let val_len = read_u32(body, &mut pos)?;
                    let namespace = read_utf8(body, &mut pos, ns_len)?;
                    let key = read_utf8(body, &mut pos, key_len)?;
                    let raw_json = read_bytes(body, &mut pos, val_len)?.to_vec();
                    EmbeddedRedoRecord::PutJson {
                        namespace,
                        key,
                        raw_json,
                    }
                }
                TAG_DEL_JSON => {
                    let ns_len = read_u16(body, &mut pos)?;
                    let key_len = read_u16(body, &mut pos)?;
                    let namespace = read_utf8(body, &mut pos, ns_len)?;
                    let key = read_utf8(body, &mut pos, key_len)?;
                    EmbeddedRedoRecord::DeleteJson { namespace, key }
                }
                TAG_PUT_BLOB => {
                    let ns_len = read_u16(body, &mut pos)?;
                    let key_len = read_u16(body, &mut pos)?;
                    let val_len = read_u32(body, &mut pos)?;
                    let namespace = read_utf8(body, &mut pos, ns_len)?;
                    let key = read_utf8(body, &mut pos, key_len)?;
                    let bytes = read_bytes(body, &mut pos, val_len)?.to_vec();
                    EmbeddedRedoRecord::PutBlob {
                        namespace,
                        key,
                        bytes,
                    }
                }
                TAG_DEL_BLOB => {
                    let ns_len = read_u16(body, &mut pos)?;
                    let key_len = read_u16(body, &mut pos)?;
                    let namespace = read_utf8(body, &mut pos, ns_len)?;
                    let key = read_utf8(body, &mut pos, key_len)?;
                    EmbeddedRedoRecord::DeleteBlob { namespace, key }
                }
                TAG_APPEND_EVENTS => {
                    let prefix_len = read_u32(body, &mut pos)?;
                    let max_items = read_u32(body, &mut pos)?;
                    let events = decode_event_list(body, &mut pos)?;
                    EmbeddedRedoRecord::AppendEvents {
                        prefix_len,
                        max_items,
                        events,
                    }
                }
                TAG_REPLACE_EVENTS => {
                    let events = decode_event_list(body, &mut pos)?;
                    EmbeddedRedoRecord::ReplaceEvents { events }
                }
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

pub(crate) fn write_and_activate_atomic(
    staging_path: &Path,
    final_path: &Path,
    data: &[u8],
    fsync: bool,
    stage: &'static str,
) -> Result<()> {
    let mut file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(staging_path)
        .map_err(|error| Error::io(stage, error))?;
    file.write_all(data)
        .map_err(|error| Error::io(stage, error))?;
    if fsync {
        file.sync_all().map_err(|error| Error::io(stage, error))?;
    }
    drop(file);
    fs::rename(staging_path, final_path).map_err(|error| Error::io(stage, error))
}
