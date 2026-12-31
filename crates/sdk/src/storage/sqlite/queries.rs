//! Read-only SQLite snapshot queries running on `ReadPool` connections inside `BEGIN DEFERRED`.

use std::collections::BTreeMap;

use bm_core::memory::{
    ConversationCatalogHead, TranscriptLifecycleState, TranscriptLocator, TranscriptRedactionState,
    TranscriptReplayView,
};
use bm_core::{Error, Result};
use rusqlite::types::Value as SqlValue;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::Value;

use crate::storage::backend::StorageSnapshot;
use crate::storage::schema::{STORE_SCHEMA_ID, STORE_SCHEMA_VERSION};
use crate::storage::transcript_index::{
    catalog_head_key, decode_term_digest_16, search_message_manifest_key, CatalogWindowQuery,
    MessageIndexWindowHit, MessageIndexWindowQuery, TRANSCRIPT_QUERY_REPAIR_STAGE,
};
use crate::storage::types::{MemoryStoreEvent, StoreSnapshot};

const QUERY_STAGE: &str = "storage_sqlite_query";
const CATALOG_INDEX_STAGE: &str = "conversation_transcript_catalog_index";

fn qcfg(e: impl std::fmt::Display) -> Error {
    Error::config(QUERY_STAGE, e.to_string())
}
fn qerr(e: rusqlite::Error) -> Error {
    Error::storage(QUERY_STAGE, e)
}

fn collect_kv_rows(
    rows: rusqlite::MappedRows<
        '_,
        impl FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<(String, String)>,
    >,
) -> Result<Vec<(String, Value)>> {
    let mut out = Vec::new();
    for row in rows {
        let (k, raw) = row.map_err(qerr)?;
        let val: Value = serde_json::from_str(&raw).map_err(qcfg)?;
        out.push((k, val));
    }
    Ok(out)
}

/// Point-in-time read-only view bound to an active SQLite transaction.
pub(crate) struct SqliteSnapshot<'conn> {
    conn: &'conn Connection,
    owns_tx: bool,
}

impl<'conn> SqliteSnapshot<'conn> {
    pub(crate) fn begin(conn: &'conn Connection) -> Result<Self> {
        conn.execute_batch("BEGIN DEFERRED").map_err(qerr)?;
        Ok(Self {
            conn,
            owns_tx: true,
        })
    }

    /// Wraps a connection that is already inside an active transaction (does not start or rollback).
    pub(crate) fn attached(conn: &'conn Connection) -> Self {
        Self {
            conn,
            owns_tx: false,
        }
    }
}

impl Drop for SqliteSnapshot<'_> {
    fn drop(&mut self) {
        if self.owns_tx {
            let _ = self.conn.execute_batch("ROLLBACK");
        }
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
            .map_err(qerr)?;
        raw.map(|s| {
            serde_json::from_str(&s)
                .map_err(|e| Error::config(QUERY_STAGE, format!("corrupt json row: {e}")))
        })
        .transpose()
    }

    fn list_json_prefix(&self, namespace: &str, prefix: &str) -> Result<Vec<(String, Value)>> {
        let upper = (!prefix.is_empty())
            .then(|| prefix_upper_bound(prefix))
            .flatten();
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT key, value_json FROM bm_kv
                 WHERE namespace = ?1 AND key >= ?2 AND (?3 IS NULL OR key < ?3)
                 ORDER BY key ASC",
            )
            .map_err(qerr)?;
        let rows = stmt
            .query_map(params![namespace, prefix, upper], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .map_err(qerr)?;
        collect_kv_rows(rows)
    }

    fn list_json_range(
        &self,
        namespace: &str,
        start_inclusive: &str,
        end_inclusive: &str,
    ) -> Result<Vec<(String, Value)>> {
        if start_inclusive > end_inclusive {
            return Ok(Vec::new());
        }
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT key, value_json FROM bm_kv
                 WHERE namespace = ?1 AND key >= ?2 AND key <= ?3
                 ORDER BY key ASC",
            )
            .map_err(qerr)?;
        let rows = stmt
            .query_map(params![namespace, start_inclusive, end_inclusive], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .map_err(qerr)?;
        collect_kv_rows(rows)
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
        let upper = (!prefix.is_empty())
            .then(|| prefix_upper_bound(prefix))
            .flatten();
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT key FROM bm_kv
                 WHERE namespace = ?1 AND key >= ?2 AND (?3 IS NULL OR key < ?3) AND (?4 IS NULL OR key > ?4)
                 ORDER BY key ASC LIMIT ?5",
            )
            .map_err(qerr)?;
        let out = stmt
            .query_map(
                params![namespace, prefix, upper, after_key, limit as i64],
                |r| r.get(0),
            )
            .map_err(qerr)?
            .map(|r| r.map_err(qerr))
            .collect();
        out
    }

    fn count_json_prefix(&self, namespace: &str, prefix: &str) -> Result<usize> {
        let upper = (!prefix.is_empty())
            .then(|| prefix_upper_bound(prefix))
            .flatten();
        let count: i64 = self
            .conn
            .query_row(
                "SELECT COUNT(*) FROM bm_kv
                 WHERE namespace = ?1 AND key >= ?2 AND (?3 IS NULL OR key < ?3)",
                params![namespace, prefix, upper],
                |r| r.get(0),
            )
            .map_err(qerr)?;
        Ok(count.max(0) as usize)
    }

    fn query_catalog_window(
        &self,
        query: &CatalogWindowQuery<'_>,
    ) -> Result<Vec<(String, ConversationCatalogHead)>> {
        if query.limit == 0 {
            return Ok(Vec::new());
        }
        let owner = query.view == TranscriptReplayView::RawOwnerOnly;
        let archived = query.include_archived;
        let activity = match (owner, archived) {
            (true, true) => "owner_activity_with_archived",
            (true, false) => "owner_activity",
            (false, true) => "activity_with_archived",
            (false, false) => "activity",
        };
        let mut sql = String::from(
            "SELECT document_key, head FROM bm_transcript_catalog WHERE space=? AND subject=?",
        );
        let mut args = vec![
            SqlValue::from(query.space.to_owned()),
            SqlValue::from(query.subject.to_owned()),
        ];
        if let Some(ch) = query.channel {
            sql.push_str(" AND channel=?");
            args.push(ch.to_owned().into());
        }
        if let Some(conv) = query.conversation {
            sql.push_str(" AND conversation=?");
            args.push(conv.to_owned().into());
        }
        sql.push_str(match (owner, archived) {
            (true, true) => " AND (owner_active OR owner_archived)",
            (true, false) => " AND owner_active",
            (false, true) => " AND (active OR archived)",
            (false, false) => " AND active",
        });
        if let Some((time, conv, last_ch)) = query.after {
            if query.channel.is_some() {
                sql.push_str(&format!(" AND ({activity}, conversation) < (?, ?)"));
            } else {
                sql.push_str(&format!(
                    " AND ({activity}, conversation, channel) < (?, ?, ?)"
                ));
            }
            args.push(format!("{time:020}").into());
            args.push(conv.to_owned().into());
            if query.channel.is_none() {
                args.push(last_ch.to_owned().into());
            }
        }
        sql.push_str(&format!(" ORDER BY {activity} DESC, conversation DESC"));
        if query.channel.is_none() {
            sql.push_str(", channel DESC");
        }
        sql.push_str(" LIMIT ?");
        args.push(SqlValue::Integer(i64::try_from(query.limit).map_err(
            |_| Error::config(CATALOG_INDEX_STAGE, "invalid page limit"),
        )?));
        let mut stmt = self
            .conn
            .prepare_cached(&sql)
            .map_err(|e| Error::storage(CATALOG_INDEX_STAGE, e))?;
        let mut rows = stmt
            .query(rusqlite::params_from_iter(&args))
            .map_err(|e| Error::storage(CATALOG_INDEX_STAGE, e))?;
        let mut heads = Vec::new();
        while let Some(row) = rows
            .next()
            .map_err(|e| Error::storage(CATALOG_INDEX_STAGE, e))?
        {
            let key = row
                .get_ref(0)
                .and_then(|v| Ok(v.as_str()?))
                .map_err(|e| Error::storage(CATALOG_INDEX_STAGE, e))?
                .to_owned();
            let raw = row
                .get_ref(1)
                .and_then(|v| Ok(v.as_str()?))
                .map_err(|e| Error::storage(CATALOG_INDEX_STAGE, e))?;
            let head: ConversationCatalogHead = serde_json::from_str(raw)
                .map_err(|e| Error::config(CATALOG_INDEX_STAGE, e.to_string()))?;
            head.validate()?;
            if head.key.memory_space_id != query.space
                || head.mounted_subject_id != query.subject
                || query.channel.is_some_and(|ch| ch != head.key.channel_id)
                || query
                    .conversation
                    .is_some_and(|id| id != head.key.conversation_id)
                || catalog_head_key(&head.key, query.subject) != key
            {
                return Err(Error::config(
                    CATALOG_INDEX_STAGE,
                    "indexed catalog row differs from owner",
                ));
            }
            heads.push((key, head));
        }
        Ok(heads)
    }

    fn query_message_index_window(
        &self,
        query: &MessageIndexWindowQuery<'_>,
    ) -> Result<Vec<MessageIndexWindowHit>> {
        if query.limit == 0 {
            return Ok(Vec::new());
        }
        let stage = TRANSCRIPT_QUERY_REPAIR_STAGE;
        let storage_err = |e: rusqlite::Error| Error::storage(stage, e);
        let timed = query.terms.is_empty();
        let term_blobs: Vec<Vec<u8>> = query
            .terms
            .iter()
            .map(|t| decode_term_digest_16(t).map(|b| b.to_vec()))
            .collect::<Result<Vec<_>>>()?;
        if query.after_key.is_none() && !timed {
            let mut check = self
                .conn
                .prepare_cached(
                    "SELECT (SELECT COUNT(*) FROM bm_visible_transcript_terms WHERE space=?1 AND subject=?2 AND term=?3)
                          = COALESCE((SELECT entries FROM bm_visible_term_counts WHERE space=?1 AND subject=?2 AND term=?3), 0)",
                )
                .map_err(storage_err)?;
            for term in &term_blobs {
                let complete: bool = check
                    .query_row(params![query.space, query.subject, term], |r| r.get(0))
                    .map_err(storage_err)?;
                if !complete {
                    return Err(Error::config(
                        stage,
                        "indexed term is missing one or more message postings",
                    ));
                }
            }
        }
        let mut predicate = String::from("space=?1 AND subject=?2");
        let mut args: Vec<SqlValue> = vec![
            query.space.to_owned().into(),
            query.subject.to_owned().into(),
        ];
        if let Some(after_k) = query.after_key {
            if timed {
                let ts = query.after_observed_at.unwrap_or(0);
                args.push(format!("{ts:020}").into());
                args.push(after_k.to_owned().into());
                predicate.push_str(" AND (observed, document_key) > (?3, ?4)");
            } else {
                args.push(after_k.to_owned().into());
                predicate.push_str(" AND document_key > ?3");
            }
        }
        let mut bind = |fragment: &str, value: String| {
            args.push(value.into());
            predicate.push_str(&format!(" AND {fragment}?{}", args.len()));
        };
        if let Some(ch) = query.channel {
            bind("channel=", ch.into());
        }
        if let Some(conv) = query.conversation {
            bind("conversation=", conv.into());
        }
        if let Some(range) = query.range {
            bind("observed>=", format!("{:020}", range.start_inclusive));
            bind("observed<", format!("{:020}", range.end_exclusive));
        }
        predicate.push_str(if query.include_archived {
            " AND lifecycle IN ('active','archived')"
        } else {
            " AND lifecycle='active'"
        });
        let mut sql = if timed {
            format!(
                "SELECT document_key FROM bm_transcript_messages
                 WHERE {predicate} AND redaction='raw_available'
                 ORDER BY observed, document_key"
            )
        } else {
            let branches = term_blobs
                .iter()
                .map(|term| {
                    args.push(SqlValue::Blob(term.clone()));
                    format!(
                        "SELECT document_key FROM bm_visible_transcript_terms WHERE {predicate} AND term=?{}",
                        args.len()
                    )
                })
                .collect::<Vec<_>>();
            format!("{} ORDER BY document_key", branches.join(" UNION "))
        };
        args.push(
            i64::try_from(query.limit)
                .map_err(|_| Error::config(stage, "invalid message index limit"))?
                .into(),
        );
        sql.push_str(&format!(" LIMIT ?{}", args.len()));
        let mut stmt = self.conn.prepare_cached(&sql).map_err(storage_err)?;
        let mut rows = stmt
            .query(rusqlite::params_from_iter(args))
            .map_err(storage_err)?;
        let mut bindings: Vec<SqlValue> = vec![
            SqlValue::Null,
            query.space.to_owned().into(),
            query.subject.to_owned().into(),
        ];
        let score_expr = if timed {
            "0".to_owned()
        } else {
            let placeholders = term_blobs
                .iter()
                .map(|term| {
                    bindings.push(SqlValue::Blob(term.clone()));
                    format!("?{}", bindings.len())
                })
                .collect::<Vec<_>>()
                .join(",");
            format!(
                "(SELECT COUNT(*) FROM bm_visible_transcript_terms WHERE space=?2 AND subject=?3 AND term IN ({placeholders}) AND document_key=?1)"
            )
        };
        let load_sql = format!(
            "SELECT message -> '$.locator', message -> '$.message_sequence', message -> '$.lifecycle', message -> '$.redaction', {score_expr}
             FROM bm_transcript_messages WHERE document_key=?1 AND space=?2 AND subject=?3"
        );
        let mut read = self.conn.prepare_cached(&load_sql).map_err(storage_err)?;
        let mut result = Vec::new();
        while let Some(row) = rows.next().map_err(storage_err)? {
            let key: String = row.get(0).map_err(storage_err)?;
            bindings[0] = key.clone().into();
            let (loc_raw, seq_raw, life_raw, red_raw, score): (
                String,
                String,
                String,
                String,
                u32,
            ) = read
                .query_row(rusqlite::params_from_iter(&bindings), |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
                })
                .map_err(storage_err)?;
            let json_err = |e: serde_json::Error| Error::config(stage, e.to_string());
            let locator: TranscriptLocator = serde_json::from_str(&loc_raw).map_err(json_err)?;
            let message_sequence: u64 = serde_json::from_str(&seq_raw).map_err(json_err)?;
            let lifecycle: TranscriptLifecycleState =
                serde_json::from_str(&life_raw).map_err(json_err)?;
            let redaction: TranscriptRedactionState =
                serde_json::from_str(&red_raw).map_err(json_err)?;
            locator.validate()?;
            if locator.message_id.is_none()
                || message_sequence == 0
                || search_message_manifest_key(&locator) != key
                || query.channel.is_some_and(|c| c != locator.key.channel_id)
                || query
                    .conversation
                    .is_some_and(|c| c != locator.key.conversation_id)
                || query
                    .range
                    .is_some_and(|r| !r.contains(locator.observed_at))
                || redaction != TranscriptRedactionState::RawAvailable
                || !(lifecycle == TranscriptLifecycleState::Active
                    || (query.include_archived && lifecycle == TranscriptLifecycleState::Archived))
                || (!timed && score == 0)
            {
                return Err(Error::config(
                    stage,
                    "native posting does not resolve to a matching message",
                ));
            }
            result.push(MessageIndexWindowHit {
                key,
                locator,
                message_sequence,
                lifecycle,
                redaction,
                score,
            });
        }
        Ok(result)
    }

    fn get_blob(&self, namespace: &str, key: &str) -> Result<Option<Vec<u8>>> {
        self.conn
            .query_row(
                "SELECT value_blob FROM bm_blobs WHERE namespace = ?1 AND key = ?2",
                params![namespace, key],
                |row| row.get(0),
            )
            .optional()
            .map_err(qerr)
    }

    fn list_blob_keys_prefix(&self, namespace: &str, prefix: &str) -> Result<Vec<String>> {
        let upper = (!prefix.is_empty())
            .then(|| prefix_upper_bound(prefix))
            .flatten();
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT key FROM bm_blobs
                 WHERE namespace = ?1 AND key >= ?2 AND (?3 IS NULL OR key < ?3)
                 ORDER BY key ASC",
            )
            .map_err(qerr)?;
        let out = stmt
            .query_map(params![namespace, prefix, upper], |r| r.get(0))
            .map_err(qerr)?
            .map(|r| r.map_err(qerr))
            .collect();
        out
    }

    fn read_events(&self) -> Result<Vec<MemoryStoreEvent>> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT payload_json FROM bm_events ORDER BY seq ASC")
            .map_err(qerr)?;
        let out = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(qerr)?
            .map(|r| {
                let raw = r.map_err(qerr)?;
                serde_json::from_str(&raw).map_err(qcfg)
            })
            .collect();
        out
    }

    fn visit_events_paged(
        &self,
        page_size: usize,
        visit: &mut dyn FnMut(&MemoryStoreEvent) -> Result<()>,
    ) -> Result<()> {
        let page = page_size.clamp(1, i64::MAX as usize);
        let mut last_seq = i64::MIN;
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT seq, payload_json FROM bm_events WHERE seq > ?1 ORDER BY seq ASC LIMIT ?2",
            )
            .map_err(qerr)?;
        loop {
            let rows: Vec<(i64, String)> = stmt
                .query_map(params![last_seq, page as i64], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })
                .map_err(qerr)?
                .map(|r| r.map_err(qerr))
                .collect::<Result<_>>()?;
            if rows.is_empty() {
                break;
            }
            let count = rows.len();
            for (seq, raw) in rows {
                last_seq = seq;
                let event: MemoryStoreEvent = serde_json::from_str(&raw).map_err(qcfg)?;
                visit(&event)?;
            }
            if count < page {
                break;
            }
        }
        Ok(())
    }

    fn export_snapshot(&self) -> Result<StoreSnapshot> {
        let mut json: BTreeMap<String, BTreeMap<String, Value>> = BTreeMap::new();
        let mut stmt = self
            .conn
            .prepare_cached("SELECT namespace, key, value_json FROM bm_kv ORDER BY namespace, key")
            .map_err(qerr)?;
        for row in stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })
            .map_err(qerr)?
        {
            let (ns, k, raw) = row.map_err(qerr)?;
            let val: Value = serde_json::from_str(&raw).map_err(qcfg)?;
            json.entry(ns).or_default().insert(k, val);
        }
        let mut blobs: BTreeMap<String, BTreeMap<String, Vec<u8>>> = BTreeMap::new();
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT namespace, key, value_blob FROM bm_blobs ORDER BY namespace, key",
            )
            .map_err(qerr)?;
        for row in stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Vec<u8>>(2)?,
                ))
            })
            .map_err(qerr)?
        {
            let (ns, k, bytes) = row.map_err(qerr)?;
            blobs.entry(ns).or_default().insert(k, bytes);
        }
        Ok(StoreSnapshot {
            schema_id: STORE_SCHEMA_ID.to_string(),
            schema_version: STORE_SCHEMA_VERSION,
            json,
            blobs,
            events: self.read_events()?,
        })
    }

    fn generation(&self) -> Result<u64> {
        let gen: i64 = self
            .conn
            .query_row("SELECT generation FROM bm_meta WHERE id = 1", [], |row| {
                row.get(0)
            })
            .map_err(qerr)?;
        Ok(gen.max(0) as u64)
    }
}

/// Lexicographic exclusive upper bound for UTF-8 prefix scans.
pub(crate) fn prefix_upper_bound(prefix: &str) -> Option<String> {
    let mut chars: Vec<char> = prefix.chars().collect();
    while let Some(ch) = chars.pop() {
        let next = match ch as u32 {
            c if c < 0xD7FF => char::from_u32(c + 1),
            0xD7FF => char::from_u32(0xE000),
            c if c < 0x10FFFF => char::from_u32(c + 1),
            _ => None,
        };
        if let Some(next_ch) = next {
            chars.push(next_ch);
            return Some(chars.into_iter().collect());
        }
    }
    None
}
