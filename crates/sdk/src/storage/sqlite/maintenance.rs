//! SQLite verification, repair (with domain hook injection), and WAL-safe atomic compaction.

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

use bm_core::{Error, Result};
use rusqlite::{params, Connection, OpenFlags, TransactionBehavior};

use crate::storage::backend::{sha256_bytes, DomainMaintenanceHook};
use crate::storage::error::{
    SqliteCompactionReport, SqliteVerificationFinding, SqliteVerificationReport,
    STORE_MEDIUM_CAPACITY_STAGE,
};
use crate::storage::sqlite::capacity::{
    observe_sqlite_file_sizes, sidecar_path, volume_growth_allowance,
};
use crate::storage::sqlite::queries::SqliteSnapshot;
use crate::storage::types::MemoryStoreEvent;

const MAINT_STAGE: &str = "storage_sqlite_maintenance";
const MAX_REPORTED_FINDINGS: usize = 64;

pub(crate) fn remove_file_if_present(path: &Path, stage: &'static str) -> Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(Error::io(stage, err)),
    }
}

fn push_finding(report: &mut SqliteVerificationReport, finding: SqliteVerificationFinding) {
    if report.findings.len() < MAX_REPORTED_FINDINGS {
        report.findings.push(finding);
    } else {
        report.omitted_findings = report.omitted_findings.saturating_add(1);
    }
}

/// Physical + structural verification plus optional domain callback.
pub(crate) fn verify_connection(
    conn: &Connection,
    domain_hook: Option<&dyn DomainMaintenanceHook>,
) -> Result<SqliteVerificationReport> {
    let mut report = SqliteVerificationReport::default();

    // 1. Native SQLite B-tree & index integrity check.
    let integrity: String = conn
        .query_row("PRAGMA integrity_check(1)", [], |r| r.get(0))
        .map_err(|e| Error::storage(MAINT_STAGE, e))?;
    report.physical_complete = integrity.eq_ignore_ascii_case("ok");
    if !report.physical_complete {
        push_finding(
            &mut report,
            SqliteVerificationFinding {
                stage: "sqlite_integrity_check",
                namespace: None,
                row_id: None,
                derived_index: false,
            },
        );
        return Ok(report);
    }

    // 2. Verify JSON parseability, Blob SHA-256 & length, and Event JSON schema.
    let snap = SqliteSnapshot::begin(conn)?;
    {
        let mut stmt = conn
            .prepare("SELECT rowid, namespace, value_json FROM bm_kv")
            .map_err(|e| Error::storage(MAINT_STAGE, e))?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })
            .map_err(|e| Error::storage(MAINT_STAGE, e))?;
        for row in rows {
            let (rowid, ns, raw) = row.map_err(|e| Error::storage(MAINT_STAGE, e))?;
            report.checked_json = report.checked_json.saturating_add(1);
            if serde_json::from_str::<serde_json::Value>(&raw).is_err() {
                push_finding(
                    &mut report,
                    SqliteVerificationFinding {
                        stage: "corrupt_json_value",
                        namespace: Some(ns),
                        row_id: Some(rowid),
                        derived_index: false,
                    },
                );
            }
        }
    }

    {
        let mut stmt = conn
            .prepare("SELECT rowid, namespace, value_blob, sha256, byte_len FROM bm_blobs")
            .map_err(|e| Error::storage(MAINT_STAGE, e))?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Vec<u8>>(2)?,
                    r.get::<_, Vec<u8>>(3)?,
                    r.get::<_, i64>(4)?,
                ))
            })
            .map_err(|e| Error::storage(MAINT_STAGE, e))?;
        for row in rows {
            let (rowid, ns, bytes, stored_sha, byte_len) =
                row.map_err(|e| Error::storage(MAINT_STAGE, e))?;
            report.checked_blobs = report.checked_blobs.saturating_add(1);
            report.accounted_blob_bytes = report
                .accounted_blob_bytes
                .saturating_add(bytes.len() as u64);
            let actual_sha = sha256_bytes(&bytes);
            if stored_sha.as_slice() != actual_sha.as_slice() || byte_len != bytes.len() as i64 {
                push_finding(
                    &mut report,
                    SqliteVerificationFinding {
                        stage: "corrupt_blob_checksum",
                        namespace: Some(ns),
                        row_id: Some(rowid),
                        derived_index: false,
                    },
                );
            }
        }
    }

    {
        let mut stmt = conn
            .prepare("SELECT seq, payload_json FROM bm_events")
            .map_err(|e| Error::storage(MAINT_STAGE, e))?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
            .map_err(|e| Error::storage(MAINT_STAGE, e))?;
        for row in rows {
            let (seq, raw) = row.map_err(|e| Error::storage(MAINT_STAGE, e))?;
            report.checked_events = report.checked_events.saturating_add(1);
            if serde_json::from_str::<MemoryStoreEvent>(&raw).is_err() {
                push_finding(
                    &mut report,
                    SqliteVerificationFinding {
                        stage: "corrupt_event_json",
                        namespace: None,
                        row_id: Some(seq),
                        derived_index: false,
                    },
                );
            }
        }
    }

    // 3. Check three-way inverted message term index parity (`bm_kv` <-> `bm_transcript_terms` <-> `bm_term_counts`).
    // Skip if authoritative `conversation_message_index` rows already failed JSON parsing in step 2,
    // and guard `json_each` with `CASE WHEN json_valid(...)` so SQLite never aborts on corrupt JSON.
    let has_corrupt_msg_json = report.findings.iter().any(|f| {
        f.stage == "corrupt_json_value"
            && f.namespace.as_deref() == Some("conversation_message_index")
    });
    let term_mismatch: bool = if has_corrupt_msg_json {
        false
    } else {
        conn.query_row(
            "SELECT
                EXISTS(
                    SELECT 1 FROM bm_kv m, json_each(CASE WHEN json_valid(m.value_json) THEN m.value_json ELSE '{}' END, '$.terms') j
                    WHERE m.namespace = 'conversation_message_index'
                      AND json_valid(m.value_json)
                      AND NOT EXISTS (
                          SELECT 1 FROM bm_transcript_terms t
                          WHERE t.space = m.value_json ->> '$.locator.key.memory_space_id'
                            AND t.subject = m.value_json ->> '$.locator.mounted_subject_id'
                            AND t.term = unhex(j.value)
                            AND t.document_key = m.key
                            AND t.message_row = m.rowid
                      )
                )
                OR EXISTS(
                    SELECT 1 FROM bm_transcript_terms t
                    WHERE NOT EXISTS (
                        SELECT 1 FROM bm_kv m, json_each(CASE WHEN json_valid(m.value_json) THEN m.value_json ELSE '{}' END, '$.terms') j
                        WHERE m.rowid = t.message_row
                          AND m.namespace = 'conversation_message_index'
                          AND json_valid(m.value_json)
                          AND m.key = t.document_key
                          AND m.value_json ->> '$.locator.key.memory_space_id' = t.space
                          AND m.value_json ->> '$.locator.mounted_subject_id' = t.subject
                          AND unhex(j.value) = t.term
                    )
                )
                OR EXISTS(
                    SELECT 1 FROM bm_term_counts c
                    WHERE c.entries != (
                        SELECT COUNT(*) FROM bm_transcript_terms t
                        WHERE t.space = c.space AND t.subject = c.subject AND t.term = c.term
                    )
                )
                OR EXISTS(
                    SELECT 1 FROM bm_transcript_terms t
                    WHERE NOT EXISTS (
                        SELECT 1 FROM bm_term_counts c
                        WHERE c.space = t.space AND c.subject = t.subject AND c.term = t.term
                    )
                )",
            [],
            |r| r.get(0),
        )
        .map_err(|e| Error::storage(MAINT_STAGE, e))?
    };
    if term_mismatch {
        push_finding(
            &mut report,
            SqliteVerificationFinding {
                stage: "transcript_term_index_mismatch",
                namespace: Some("conversation_message_index".to_string()),
                row_id: None,
                derived_index: true,
            },
        );
    }

    // 4. Run optional domain hook injected by `runtime/`.
    if let Some(hook) = domain_hook {
        for finding in hook.verify_domain(&snap)? {
            push_finding(&mut report, finding);
        }
    }

    drop(snap);
    report.logical_complete = report.findings.is_empty() && report.omitted_findings == 0;
    Ok(report)
}

/// Rebuild derived transcript term index tables from authoritative `bm_kv` rows.
pub(crate) fn rebuild_transcript_term_indexes(conn: &mut Connection) -> Result<()> {
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| Error::storage(MAINT_STAGE, e))?;
    tx.execute_batch(
        "DELETE FROM bm_transcript_terms;
         DELETE FROM bm_term_counts;
         INSERT INTO bm_term_counts(space, subject, term, entries)
         SELECT
           m.value_json ->> '$.locator.key.memory_space_id',
           m.value_json ->> '$.locator.mounted_subject_id',
           unhex(j.value),
           COUNT(*)
         FROM bm_kv m, json_each(m.value_json, '$.terms') j
         WHERE m.namespace = 'conversation_message_index'
         GROUP BY 1, 2, 3;
         INSERT INTO bm_transcript_terms(space, subject, term, document_key, channel, conversation, lifecycle, observed, message_row)
         SELECT
           m.value_json ->> '$.locator.key.memory_space_id',
           m.value_json ->> '$.locator.mounted_subject_id',
           unhex(j.value),
           m.key,
           m.value_json ->> '$.locator.key.channel_id',
           m.value_json ->> '$.locator.key.conversation_id',
           m.value_json ->> '$.lifecycle',
           substr('00000000000000000000' || (m.value_json -> '$.locator.observed_at'), -20),
           m.rowid
         FROM bm_kv m, json_each(m.value_json, '$.terms') j
         WHERE m.namespace = 'conversation_message_index';",
    )
    .map_err(|e| Error::storage(MAINT_STAGE, e))?;
    tx.commit().map_err(|e| Error::storage(MAINT_STAGE, e))?;
    Ok(())
}

struct TempFileGuard(Option<PathBuf>);

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = fs::remove_file(&path);
            let _ = fs::remove_file(sidecar_path(&path, "-wal"));
            let _ = fs::remove_file(sidecar_path(&path, "-shm"));
            let _ = fs::remove_file(sidecar_path(&path, "-journal"));
        }
    }
}

/// WAL-safe atomic compaction executed ONLY while `lifecycle_gate.write()` is held and
/// `ReadPool` has already been completely drained & closed.
///
/// Steps:
/// 1. `PRAGMA wal_checkpoint(TRUNCATE)` on `writer` and assert `busy == 0`.
/// 2. `VACUUM INTO <tmp>` in the same directory.
/// 3. `fsync(<tmp>)` + verify `integrity_check` and `bm_meta.store_id` on `<tmp>`.
/// 4. Drop/close `writer` (ZERO open handles to main DB or WAL remain in process).
/// 5. Atomic `rename(<tmp>, <main>)`, remove stale `-wal`/`-shm` sidecars, and `fsync` parent dir.
pub(crate) fn compact_drained_store(
    writer_slot: &mut Option<Connection>,
    main_path: &Path,
    expected_store_id: [u8; 16],
    fsync: bool,
) -> Result<SqliteCompactionReport> {
    if volume_growth_allowance(main_path)? == 0 {
        return Err(Error::config_code(
            STORE_MEDIUM_CAPACITY_STAGE,
            "filesystem_headroom_exhausted",
        ));
    }
    let (before_bytes, before_wal_bytes) = observe_sqlite_file_sizes(main_path);

    let writer = writer_slot
        .as_mut()
        .ok_or_else(|| Error::config_code(MAINT_STAGE, "sqlite_writer_closed"))?;

    // 1. Force full WAL checkpoint and verify zero busy readers remain.
    let (busy, _log, _checkpointed): (i64, i64, i64) = writer
        .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .map_err(|e| Error::storage(MAINT_STAGE, e))?;
    if busy != 0 {
        return Err(Error::config_code(
            MAINT_STAGE,
            "wal_checkpoint_busy_during_compaction",
        ));
    }

    // 2. Stage compacted DB in the same directory so `rename` is atomic on the same filesystem.
    let tmp_path = sidecar_path(main_path, ".compact.tmp");
    remove_file_if_present(&tmp_path, MAINT_STAGE)?;
    let mut tmp_guard = TempFileGuard(Some(tmp_path.clone()));
    let tmp_str = tmp_path
        .to_str()
        .ok_or_else(|| Error::invalid_input(MAINT_STAGE, "compaction path must be valid UTF-8"))?;

    writer
        .execute("VACUUM INTO ?1", params![tmp_str])
        .map_err(|e| Error::storage(MAINT_STAGE, e))?;

    // 3. Fsync and verify staged DB integrity + immutable store_id before replacing main DB.
    if fsync {
        let f = File::open(&tmp_path).map_err(|e| Error::io(MAINT_STAGE, e))?;
        f.sync_all().map_err(|e| Error::io(MAINT_STAGE, e))?;
    }
    {
        let verify_conn = Connection::open_with_flags(&tmp_path, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|e| Error::storage(MAINT_STAGE, e))?;
        let ok: String = verify_conn
            .query_row("PRAGMA integrity_check(1)", [], |r| r.get(0))
            .map_err(|e| Error::storage(MAINT_STAGE, e))?;
        if !ok.eq_ignore_ascii_case("ok") {
            return Err(Error::config_code(
                MAINT_STAGE,
                "compacted_candidate_integrity_failed",
            ));
        }
        let candidate_id: Vec<u8> = verify_conn
            .query_row("SELECT store_id FROM bm_meta WHERE id = 1", [], |r| {
                r.get(0)
            })
            .map_err(|e| Error::storage(MAINT_STAGE, e))?;
        if candidate_id.as_slice() != expected_store_id.as_slice() {
            return Err(Error::config_code(
                MAINT_STAGE,
                "compacted_candidate_store_id_mismatch",
            ));
        }
    }

    // 4. Close `writer` completely so zero open handles exist (Unix inode safety + Windows sharing).
    drop(writer_slot.take());

    // 5. Remove stale sidecars BEFORE/AFTER atomic rename so no old WAL frame can ever replay.
    remove_file_if_present(&sidecar_path(main_path, "-wal"), MAINT_STAGE)?;
    remove_file_if_present(&sidecar_path(main_path, "-shm"), MAINT_STAGE)?;
    fs::rename(&tmp_path, main_path).map_err(|e| Error::io(MAINT_STAGE, e))?;
    tmp_guard.0 = None;
    remove_file_if_present(&sidecar_path(main_path, "-wal"), MAINT_STAGE)?;
    remove_file_if_present(&sidecar_path(main_path, "-shm"), MAINT_STAGE)?;

    #[cfg(unix)]
    if fsync {
        if let Some(parent) = main_path.parent() {
            let dir_fd = File::open(parent).map_err(|e| Error::io(MAINT_STAGE, e))?;
            dir_fd.sync_all().map_err(|e| Error::io(MAINT_STAGE, e))?;
        }
    }

    let (after_bytes, _) = observe_sqlite_file_sizes(main_path);
    let total_before = before_bytes.saturating_add(before_wal_bytes);
    Ok(SqliteCompactionReport {
        physical_store_id: expected_store_id,
        before_bytes,
        after_bytes,
        before_wal_bytes,
        reclaimed_bytes: total_before.saturating_sub(after_bytes),
        checkpointed: true,
    })
}
