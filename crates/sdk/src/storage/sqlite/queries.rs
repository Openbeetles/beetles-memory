//! Read-only SQLite snapshot queries running on `ReadPool` connections inside `BEGIN DEFERRED`.

use std::collections::BTreeMap;

use bm_core::{Error, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::Value;

use crate::storage::backend::StorageSnapshot;
use crate::storage::schema::{STORE_SCHEMA_ID, STORE_SCHEMA_VERSION};
use crate::storage::types::{MemoryStoreEvent, StoreSnapshot};

const QUERY_STAGE: &str = "storage_sqlite_query";

/// Point-in-time read-only view bound to an active SQLite `BEGIN DEFERRED` transaction.
pub(crate) struct SqliteSnapshot<'conn> {
    conn: &'conn Connection,
}

impl<'conn> SqliteSnapshot<'conn> {
    pub(crate) fn begin(conn: &'conn Connection) -> Result<Self> {
        conn.execute_batch("BEGIN DEFERRED")
            .map_err(|e| Error::storage(QUERY_STAGE, e))?;
        Ok(Self { conn })
    }
}

impl Drop for SqliteSnapshot<'_> {
    fn drop(&mut self) {
        let _ = self.conn.execute_batch("ROLLBACK");
    }
}

impl StorageSnapshot for SqliteSnapshot<'_> {
    fn get_json(&self, namespace: &str, key: &str) -> Result<Option<Value>> {
        let raw: Option<String> = self
            .conn
            .query_row(
                "SELECT value_json FROM bm_kv WHERE namespace = ?1 AND key = ?2",
                params![namespace, key],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| Error::storage(QUERY_STAGE, e))?;
        raw.map(|s| {
            serde_json::from_str(&s)
                .map_err(|e| Error::config(QUERY_STAGE, format!("corrupt json row: {e}")))
        })
        .transpose()
    }

    fn list_json_prefix(&self, namespace: &str, prefix: &str) -> Result<Vec<(String, Value)>> {
        let mut out = Vec::new();
        if prefix.is_empty() {
            let mut stmt = self
                .conn
                .prepare_cached(
                    "SELECT key, value_json FROM bm_kv WHERE namespace = ?1 ORDER BY key ASC",
                )
                .map_err(|e| Error::storage(QUERY_STAGE, e))?;
            let rows = stmt
                .query_map(params![namespace], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })
                .map_err(|e| Error::storage(QUERY_STAGE, e))?;
            for row in rows {
                let (k, raw) = row.map_err(|e| Error::storage(QUERY_STAGE, e))?;
                let val: Value = serde_json::from_str(&raw)
                    .map_err(|e| Error::config(QUERY_STAGE, e.to_string()))?;
                out.push((k, val));
            }
        } else {
            let upper = prefix_upper_bound(prefix);
            let mut stmt = self
                .conn
                .prepare_cached(
                    "SELECT key, value_json FROM bm_kv
                     WHERE namespace = ?1 AND key >= ?2 AND (?3 IS NULL OR key < ?3)
                     ORDER BY key ASC",
                )
                .map_err(|e| Error::storage(QUERY_STAGE, e))?;
            let rows = stmt
                .query_map(params![namespace, prefix, upper], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })
                .map_err(|e| Error::storage(QUERY_STAGE, e))?;
            for row in rows {
                let (k, raw) = row.map_err(|e| Error::storage(QUERY_STAGE, e))?;
                let val: Value = serde_json::from_str(&raw)
                    .map_err(|e| Error::config(QUERY_STAGE, e.to_string()))?;
                out.push((k, val));
            }
        }
        Ok(out)
    }

    fn list_json_keys_prefix_window(
        &self,
        namespace: &str,
        prefix: &str,
        after_key: Option<&str>,
        limit: usize,
    ) -> Result<Vec<String>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let upper = if prefix.is_empty() {
            None
        } else {
            prefix_upper_bound(prefix)
        };
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT key FROM bm_kv
                 WHERE namespace = ?1
                   AND key >= ?2
                   AND (?3 IS NULL OR key < ?3)
                   AND (?4 IS NULL OR key > ?4)
                 ORDER BY key ASC
                 LIMIT ?5",
            )
            .map_err(|e| Error::storage(QUERY_STAGE, e))?;
        let rows = stmt
            .query_map(
                params![namespace, prefix, upper, after_key, limit as i64],
                |row| row.get::<_, String>(0),
            )
            .map_err(|e| Error::storage(QUERY_STAGE, e))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| Error::storage(QUERY_STAGE, e))?);
        }
        Ok(out)
    }

    fn count_json_prefix(&self, namespace: &str, prefix: &str) -> Result<usize> {
        let count: i64 = if prefix.is_empty() {
            self.conn
                .query_row(
                    "SELECT COUNT(*) FROM bm_kv WHERE namespace = ?1",
                    params![namespace],
                    |row| row.get(0),
                )
                .map_err(|e| Error::storage(QUERY_STAGE, e))?
        } else {
            let upper = prefix_upper_bound(prefix);
            self.conn
                .query_row(
                    "SELECT COUNT(*) FROM bm_kv
                     WHERE namespace = ?1 AND key >= ?2 AND (?3 IS NULL OR key < ?3)",
                    params![namespace, prefix, upper],
                    |row| row.get(0),
                )
                .map_err(|e| Error::storage(QUERY_STAGE, e))?
        };
        Ok(count.max(0) as usize)
    }

    fn get_blob(&self, namespace: &str, key: &str) -> Result<Option<Vec<u8>>> {
        self.conn
            .query_row(
                "SELECT value_blob FROM bm_blobs WHERE namespace = ?1 AND key = ?2",
                params![namespace, key],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| Error::storage(QUERY_STAGE, e))
    }

    fn list_blob_keys_prefix(&self, namespace: &str, prefix: &str) -> Result<Vec<String>> {
        let upper = if prefix.is_empty() {
            None
        } else {
            prefix_upper_bound(prefix)
        };
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT key FROM bm_blobs
                 WHERE namespace = ?1 AND key >= ?2 AND (?3 IS NULL OR key < ?3)
                 ORDER BY key ASC",
            )
            .map_err(|e| Error::storage(QUERY_STAGE, e))?;
        let rows = stmt
            .query_map(params![namespace, prefix, upper], |row| {
                row.get::<_, String>(0)
            })
            .map_err(|e| Error::storage(QUERY_STAGE, e))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| Error::storage(QUERY_STAGE, e))?);
        }
        Ok(out)
    }

    fn read_events(&self) -> Result<Vec<MemoryStoreEvent>> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT payload_json FROM bm_events ORDER BY seq ASC")
            .map_err(|e| Error::storage(QUERY_STAGE, e))?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|e| Error::storage(QUERY_STAGE, e))?;
        let mut out = Vec::new();
        for row in rows {
            let raw = row.map_err(|e| Error::storage(QUERY_STAGE, e))?;
            let ev: MemoryStoreEvent = serde_json::from_str(&raw)
                .map_err(|e| Error::config(QUERY_STAGE, e.to_string()))?;
            out.push(ev);
        }
        Ok(out)
    }

    fn export_snapshot(&self) -> Result<StoreSnapshot> {
        let mut json: BTreeMap<String, BTreeMap<String, Value>> = BTreeMap::new();
        {
            let mut stmt = self
                .conn
                .prepare_cached(
                    "SELECT namespace, key, value_json FROM bm_kv ORDER BY namespace ASC, key ASC",
                )
                .map_err(|e| Error::storage(QUERY_STAGE, e))?;
            let rows = stmt
                .query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                })
                .map_err(|e| Error::storage(QUERY_STAGE, e))?;
            for row in rows {
                let (ns, k, raw) = row.map_err(|e| Error::storage(QUERY_STAGE, e))?;
                let val: Value = serde_json::from_str(&raw)
                    .map_err(|e| Error::config(QUERY_STAGE, e.to_string()))?;
                json.entry(ns).or_default().insert(k, val);
            }
        }
        let mut blobs: BTreeMap<String, BTreeMap<String, Vec<u8>>> = BTreeMap::new();
        {
            let mut stmt = self
                .conn
                .prepare_cached(
                    "SELECT namespace, key, value_blob FROM bm_blobs ORDER BY namespace ASC, key ASC",
                )
                .map_err(|e| Error::storage(QUERY_STAGE, e))?;
            let rows = stmt
                .query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, Vec<u8>>(2)?,
                    ))
                })
                .map_err(|e| Error::storage(QUERY_STAGE, e))?;
            for row in rows {
                let (ns, k, bytes) = row.map_err(|e| Error::storage(QUERY_STAGE, e))?;
                blobs.entry(ns).or_default().insert(k, bytes);
            }
        }
        let events = self.read_events()?;
        Ok(StoreSnapshot {
            schema_id: STORE_SCHEMA_ID.to_string(),
            schema_version: STORE_SCHEMA_VERSION,
            json,
            blobs,
            events,
        })
    }

    fn generation(&self) -> Result<u64> {
        let gen: i64 = self
            .conn
            .query_row("SELECT generation FROM bm_meta WHERE id = 1", [], |row| {
                row.get(0)
            })
            .map_err(|e| Error::storage(QUERY_STAGE, e))?;
        Ok(gen.max(0) as u64)
    }
}

/// Lexicographic exclusive upper bound for UTF-8 prefix scans.
///
/// UTF-8 byte order matches Unicode scalar value (`char`) order, so advancing the
/// trailing scalar (skipping the surrogate range `0xD800..=0xDFFF`) yields the exact
/// minimal UTF-8 string strictly greater than every string starting with `prefix`.
pub(crate) fn prefix_upper_bound(prefix: &str) -> Option<String> {
    let mut chars: Vec<char> = prefix.chars().collect();
    while let Some(ch) = chars.pop() {
        let code = ch as u32;
        let next = if code < 0xD7FF {
            char::from_u32(code + 1)
        } else if code == 0xD7FF {
            char::from_u32(0xE000)
        } else if code < 0x10FFFF {
            char::from_u32(code + 1)
        } else {
            None
        };
        if let Some(next_ch) = next {
            chars.push(next_ch);
            return Some(chars.into_iter().collect());
        }
    }
    None
}
