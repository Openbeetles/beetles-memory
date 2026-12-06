use super::*;
use crate::compact_runtime::digest::encode_hex_32;
use rusqlite::{params, Connection, OptionalExtension, Transaction};

const CONTINUITY_CAPSULE_INDEX_VERSION: u32 = 1;
const REL_PATH_CONTINUITY_CAPSULE_INDEX: &str = "memory/continuity_capsule_index.sqlite3";
const CONTINUITY_CAPSULE_INDEX_CANDIDATE_LIMIT: usize = 24;

pub(super) fn continuity_capsule_index_hints_sqlite(
    capsules: &[ContinuityCapsule],
    scope_kind: ContinuityCapsuleScopeKind,
    scope_id: &str,
    normalized_query: &str,
    terms: &[String],
    preferred_chat_id: Option<&str>,
) -> Result<HashMap<String, ContinuityCapsuleIndexHint>> {
    let Some(root) = crate::platform::sqlite_index_state_dir()? else {
        return Err(crate::error::Error::config(
            "continuity_capsule_index",
            "sqlite index state dir is not configured",
        ));
    };
    let path = root.join(REL_PATH_CONTINUITY_CAPSULE_INDEX);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| crate::error::Error::io("continuity_capsule_index", e))?;
    }
    let mut conn = Connection::open(path)
        .map_err(|e| crate::error::Error::config("continuity_capsule_index", e.to_string()))?;
    ensure_continuity_capsule_sqlite_schema(&conn)?;
    let snapshot = capsule_index_snapshot(&mut conn, capsules)?;
    let hints = query_continuity_capsule_hints_sqlite(
        &snapshot,
        scope_kind,
        scope_id,
        normalized_query,
        terms,
        preferred_chat_id,
    )?;
    snapshot
        .commit()
        .map_err(|e| crate::error::Error::config("continuity_capsule_index", e.to_string()))?;
    Ok(hints)
}

/// 签名和 FTS 行属于同一个 SQLite 快照。共享缓存被其他主体重建后，进行中的召回仍读取自己核过的内容。
fn capsule_index_snapshot<'a>(
    conn: &'a mut Connection,
    capsules: &[ContinuityCapsule],
) -> Result<Transaction<'a>> {
    let signature = encode_hex_32(&continuity_capsule_set_digest(capsules)?);
    let tx = conn
        .transaction()
        .map_err(|e| crate::error::Error::config("continuity_capsule_index", e.to_string()))?;
    if continuity_capsule_sqlite_needs_rebuild(&tx, &signature)? {
        continuity_capsule_sqlite_rebuild(&tx, capsules, &signature)?;
    }
    Ok(tx)
}

fn ensure_continuity_capsule_sqlite_schema(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS continuity_capsule_meta (
            key TEXT PRIMARY KEY,
            value TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS continuity_capsule_documents (
            capsule_id TEXT PRIMARY KEY,
            kind TEXT NOT NULL,
            status TEXT NOT NULL,
            scope_kind TEXT NOT NULL,
            scope_id TEXT NOT NULL,
            source_chat_id TEXT,
            run_id TEXT,
            topic TEXT NOT NULL,
            summary TEXT NOT NULL,
            outcome TEXT NOT NULL,
            next_step TEXT NOT NULL,
            decisions TEXT NOT NULL,
            unresolved TEXT NOT NULL,
            provenance_refs TEXT NOT NULL,
            updated_at INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_continuity_capsule_documents_scope
            ON continuity_capsule_documents(scope_kind, scope_id);
        CREATE INDEX IF NOT EXISTS idx_continuity_capsule_documents_updated
            ON continuity_capsule_documents(updated_at);
        CREATE VIRTUAL TABLE IF NOT EXISTS continuity_capsule_documents_fts USING fts5(
            capsule_id UNINDEXED,
            topic,
            summary,
            outcome,
            next_step,
            decisions,
            unresolved,
            provenance_refs,
            tokenize='unicode61 remove_diacritics 2'
        );",
    )
    .map_err(|e| crate::error::Error::config("continuity_capsule_index", e.to_string()))
}

fn continuity_capsule_sqlite_needs_rebuild(
    conn: &Transaction<'_>,
    signature: &str,
) -> Result<bool> {
    let version = conn
        .query_row(
            "SELECT value FROM continuity_capsule_meta WHERE key = 'version'",
            [],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(|e| crate::error::Error::config("continuity_capsule_index", e.to_string()))?;
    if version.as_deref() != Some(&CONTINUITY_CAPSULE_INDEX_VERSION.to_string()) {
        return Ok(true);
    }
    let stored_signature = conn
        .query_row(
            "SELECT value FROM continuity_capsule_meta WHERE key = 'signature'",
            [],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(|e| crate::error::Error::config("continuity_capsule_index", e.to_string()))?;
    Ok(stored_signature.as_deref() != Some(signature))
}

fn continuity_capsule_sqlite_rebuild(
    tx: &Transaction<'_>,
    capsules: &[ContinuityCapsule],
    signature: &str,
) -> Result<()> {
    tx.execute("DELETE FROM continuity_capsule_documents_fts", [])
        .map_err(|e| crate::error::Error::config("continuity_capsule_index", e.to_string()))?;
    tx.execute("DELETE FROM continuity_capsule_documents", [])
        .map_err(|e| crate::error::Error::config("continuity_capsule_index", e.to_string()))?;
    for capsule in capsules {
        tx.execute(
            "INSERT INTO continuity_capsule_documents (
                capsule_id, kind, status, scope_kind, scope_id, source_chat_id, run_id,
                topic, summary, outcome, next_step, decisions, unresolved,
                provenance_refs, updated_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
            params![
                capsule.capsule_id,
                capsule.kind.label(),
                capsule.status.label(),
                capsule.scope_kind.label(),
                capsule.scope_id,
                if capsule.source_chat_id.is_empty() {
                    None::<String>
                } else {
                    Some(capsule.source_chat_id.clone())
                },
                if capsule.run_id.is_empty() {
                    None::<String>
                } else {
                    Some(capsule.run_id.clone())
                },
                capsule.topic,
                capsule.summary,
                capsule.outcome,
                capsule.next_step,
                capsule.decisions.join("\n"),
                capsule.unresolved.join("\n"),
                capsule.provenance_refs.join("\n"),
                capsule.updated_at as i64,
            ],
        )
        .map_err(|e| crate::error::Error::config("continuity_capsule_index", e.to_string()))?;
        let rowid = tx.last_insert_rowid();
        tx.execute(
            "INSERT INTO continuity_capsule_documents_fts(
                rowid, capsule_id, topic, summary, outcome, next_step, decisions,
                unresolved, provenance_refs
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                rowid,
                capsule.capsule_id,
                capsule.topic,
                capsule.summary,
                capsule.outcome,
                capsule.next_step,
                capsule.decisions.join(" "),
                capsule.unresolved.join(" "),
                capsule.provenance_refs.join(" "),
            ],
        )
        .map_err(|e| crate::error::Error::config("continuity_capsule_index", e.to_string()))?;
    }
    tx.execute(
        "INSERT INTO continuity_capsule_meta(key, value) VALUES('version', ?1)
         ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        params![CONTINUITY_CAPSULE_INDEX_VERSION.to_string()],
    )
    .map_err(|e| crate::error::Error::config("continuity_capsule_index", e.to_string()))?;
    tx.execute(
        "INSERT INTO continuity_capsule_meta(key, value) VALUES('signature', ?1)
         ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        params![signature],
    )
    .map_err(|e| crate::error::Error::config("continuity_capsule_index", e.to_string()))?;
    Ok(())
}

fn query_continuity_capsule_hints_sqlite(
    conn: &Transaction<'_>,
    scope_kind: ContinuityCapsuleScopeKind,
    scope_id: &str,
    normalized_query: &str,
    terms: &[String],
    preferred_chat_id: Option<&str>,
) -> Result<HashMap<String, ContinuityCapsuleIndexHint>> {
    let Some(match_expr) = continuity_capsule_match_expression(normalized_query, terms) else {
        return Ok(HashMap::new());
    };
    let mut stmt = conn
        .prepare(
            "SELECT d.capsule_id, d.source_chat_id, bm25(
                    continuity_capsule_documents_fts, 5.0, 2.0, 1.8, 1.5, 1.3, 1.3, 1.0
             ) AS rank
             FROM continuity_capsule_documents_fts
             JOIN continuity_capsule_documents d ON d.rowid = continuity_capsule_documents_fts.rowid
             WHERE continuity_capsule_documents_fts MATCH ?1
               AND d.scope_kind = ?2
               AND d.scope_id = ?3
             ORDER BY CASE
                    WHEN ?4 IS NOT NULL AND d.source_chat_id = ?4 THEN 0
                    ELSE 1
                 END ASC,
                 rank ASC,
                 d.updated_at DESC
             LIMIT ?5",
        )
        .map_err(|e| crate::error::Error::config("continuity_capsule_index", e.to_string()))?;
    let rows = stmt
        .query_map(
            params![
                match_expr,
                scope_kind.label(),
                scope_id,
                preferred_chat_id
                    .map(str::trim)
                    .filter(|value| !value.is_empty()),
                CONTINUITY_CAPSULE_INDEX_CANDIDATE_LIMIT as i64,
            ],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, f64>(2)?,
                ))
            },
        )
        .map_err(|e| crate::error::Error::config("continuity_capsule_index", e.to_string()))?;
    let mut hints = HashMap::new();
    for (idx, row) in rows.enumerate() {
        let (capsule_id, source_chat_id, _rank) = row
            .map_err(|e| crate::error::Error::config("continuity_capsule_index", e.to_string()))?;
        let semantic_bonus = match idx {
            0 => 14,
            1 => 11,
            2 => 9,
            3 => 7,
            4..=7 => 5,
            _ => 3,
        };
        let same_chat = preferred_chat_id
            .map(str::trim)
            .filter(|value| !value.is_empty())
            == source_chat_id.as_deref();
        let mut reasons = vec!["indexed continuity hit".to_string()];
        if same_chat {
            reasons.push("indexed same-chat prior".to_string());
        }
        hints.insert(
            capsule_id,
            ContinuityCapsuleIndexHint {
                semantic_bonus: semantic_bonus + u32::from(same_chat) * 2,
                reasons,
            },
        );
    }
    Ok(hints)
}

fn continuity_capsule_match_expression(normalized_query: &str, terms: &[String]) -> Option<String> {
    let mut parts = Vec::new();
    if normalized_query.contains(' ') {
        parts.push(format!("\"{}\"", normalized_query.replace('"', "\"\"")));
    }
    for term in terms {
        let escaped = term.replace('"', "\"\"");
        if escaped.trim().is_empty() {
            continue;
        }
        parts.push(format!("\"{}\"", escaped));
    }
    parts.compact_sort();
    parts.dedup();
    (!parts.is_empty()).then(|| parts.join(" OR "))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn matches_term(tx: &Transaction<'_>, record: &ContinuityCapsule, term: &str) -> bool {
        query_continuity_capsule_hints_sqlite(
            tx,
            record.scope_kind,
            &record.scope_id,
            term,
            &[term.to_owned()],
            None,
        )
        .unwrap()
        .contains_key(&record.capsule_id)
    }

    #[test]
    fn continuity_capsule_fts_keeps_owner_snapshot_while_another_connection_rebuilds() {
        let mut capsules = Vec::new();
        let draft = ContinuityCapsuleDraft {
            scope_id: "shared-chat".into(),
            run_id: "shared-run".into(),
            topic: "handoff".into(),
            summary: "cerulean".into(),
            ..Default::default()
        };
        let (seed, _) = plan_continuity_capsules(&[], &[draft], 10).unwrap();
        seed.apply_to(&mut capsules).unwrap();
        let a = capsules.pop().unwrap();
        let b = ContinuityCapsule {
            summary: "vermilion".into(),
            ..a.clone()
        };
        assert_eq!(a.capsule_id, b.capsule_id);

        let dir = std::env::temp_dir().join(format!(
            "bm-capsule-fts-{}-{}",
            std::process::id(),
            crate::util::current_unix_ms()
        ));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("index.sqlite3");
        {
            let mut reader = Connection::open(&path).unwrap();
            let mut writer = Connection::open(&path).unwrap();
            // WAL 允许第二个连接在第一个读快照仍然打开时完成提交。
            let mode: String = reader
                .query_row("PRAGMA journal_mode=WAL", [], |row| row.get(0))
                .unwrap();
            assert_eq!(mode, "wal");
            ensure_continuity_capsule_sqlite_schema(&reader).unwrap();
            capsule_index_snapshot(&mut reader, std::slice::from_ref(&a))
                .unwrap()
                .commit()
                .unwrap();
            let pinned = capsule_index_snapshot(&mut reader, std::slice::from_ref(&a)).unwrap();
            let replacement =
                capsule_index_snapshot(&mut writer, std::slice::from_ref(&b)).unwrap();
            assert!(matches_term(&replacement, &b, "vermilion"));
            assert!(!matches_term(&replacement, &b, "cerulean"));
            replacement.commit().unwrap();
            assert!(matches_term(&pinned, &a, "cerulean"));
            assert!(!matches_term(&pinned, &a, "vermilion"));
            pinned.commit().unwrap();
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
