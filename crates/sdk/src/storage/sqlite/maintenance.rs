//! SQLite verification, repair (with domain hook injection), and WAL-safe atomic compaction.

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

use bm_core::budget::RuntimeBudgetAuthority;
use bm_core::{Error, Result};
use rusqlite::{params, Connection, OpenFlags, TransactionBehavior};

use crate::storage::backend::{
    sha256_bytes, validate_write_batch, DomainMaintenanceHook, STORAGE_TX_STAGE,
};
use crate::storage::config::{
    budget_error, enforce_event_key_budget, enforce_logical_key_budget,
    open_runtime_budget_authority, resolve_store_capacity, StoreBackendConfig, StoreCapacityBudget,
};
use crate::storage::error::{
    SqliteCompactionReport, SqliteRepairOutcome, SqliteVerificationFinding,
    SqliteVerificationReport, STORE_MEDIUM_CAPACITY_STAGE,
};
use crate::storage::schema::{
    lookup_blob_namespace, lookup_json_namespace, STORE_SCHEMA_ID, STORE_SCHEMA_VERSION,
};
use crate::storage::sqlite::capacity::{
    authority_growth_allowance, now_unix_secs, observe_sqlite_file_sizes, sidecar_path,
};
use crate::storage::sqlite::cleanup_sqlite_files;
use crate::storage::sqlite::ddl::{ensure_derived_ddl, DERIVED_DDL_OBJECTS, SQLITE_APPLICATION_ID};
use crate::storage::sqlite::preflight::{
    preflight_sqlite_existing, verify_unchanged_identity, SqlitePreflightMode,
};
use crate::storage::sqlite::queries::SqliteSnapshot;
use crate::storage::sqlite::tx::{read_counts, verify_preconditions_in_tx};
use crate::storage::transcript_index::is_derived_transcript_query_namespace;
use crate::storage::types::{MemoryStoreEvent, Mutation, WriteBatch};

const MAINT_STAGE: &str = "storage_sqlite_maintenance";
const MAX_REPORTED_FINDINGS: usize = 64;

pub(crate) fn remove_file_if_present(path: &Path, stage: &'static str) -> Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(Error::io(stage, err)),
    }
}

fn push_finding(
    report: &mut SqliteVerificationReport,
    stage: &'static str,
    namespace: Option<String>,
    row_id: Option<i64>,
    derived_index: bool,
) {
    if report.findings.len() < MAX_REPORTED_FINDINGS {
        report.findings.push(SqliteVerificationFinding {
            stage,
            namespace,
            row_id,
            derived_index,
        });
    } else {
        report.omitted_findings = report.omitted_findings.saturating_add(1);
    }
}

fn cap_err() -> Error {
    Error::config_code(STORE_MEDIUM_CAPACITY_STAGE, "filesystem_headroom_exhausted")
}

fn mcode(code: &'static str) -> Error {
    Error::config_code(MAINT_STAGE, code)
}

pub(crate) fn verify_connection(
    conn: &Connection,
    capacity: StoreCapacityBudget,
    domain_hook: Option<&dyn DomainMaintenanceHook>,
) -> Result<SqliteVerificationReport> {
    verify_connection_with_snapshot(conn, &SqliteSnapshot::begin(conn)?, capacity, domain_hook)
}

pub(crate) fn verify_connection_in_tx(
    conn: &Connection,
    capacity: StoreCapacityBudget,
    domain_hook: Option<&dyn DomainMaintenanceHook>,
) -> Result<SqliteVerificationReport> {
    verify_connection_with_snapshot(conn, &SqliteSnapshot::attached(conn), capacity, domain_hook)
}

fn verify_connection_with_snapshot(
    conn: &Connection,
    snap: &SqliteSnapshot<'_>,
    capacity: StoreCapacityBudget,
    domain_hook: Option<&dyn DomainMaintenanceHook>,
) -> Result<SqliteVerificationReport> {
    let mut report = SqliteVerificationReport::default();

    // 1. Native SQLite B-tree & index integrity check.
    let integrity: String = conn
        .query_row("PRAGMA integrity_check(1)", [], |r| r.get(0))
        .map_err(|e| Error::storage(MAINT_STAGE, e))?;
    report.physical_complete = integrity.eq_ignore_ascii_case("ok");
    if !report.physical_complete {
        push_finding(&mut report, "sqlite_integrity_check", None, None, false);
        return Ok(report);
    }

    // 2. Verify JSON registry/key/parseability, Blob registry/key/pre-read size/SHA-256, and Event contract/column parity.
    let mut has_corrupt_msg_json = false;
    let mut has_authoritative_corrupt_json = false;
    {
        let mut stmt = conn
            .prepare("SELECT rowid, namespace, key, value_json FROM bm_kv")
            .map_err(merr)?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })
            .map_err(merr)?;
        for row in rows {
            let (rowid, ns, key, raw) = row.map_err(merr)?;
            report.checked_json = report.checked_json.saturating_add(1);
            let derived = is_derived_transcript_query_namespace(&ns);
            if lookup_json_namespace(&ns).is_none() {
                push_finding(
                    &mut report,
                    "unregistered_json_namespace",
                    Some(ns.clone()),
                    Some(rowid),
                    false,
                );
            } else if key.is_empty()
                || key.chars().any(char::is_control)
                || enforce_logical_key_budget(capacity, &ns, &key, "verify_json").is_err()
            {
                if ns == "conversation_message_index" {
                    has_corrupt_msg_json = true;
                }
                push_finding(
                    &mut report,
                    "invalid_json_key",
                    Some(ns.clone()),
                    Some(rowid),
                    derived,
                );
            }
            if serde_json::from_str::<serde_json::Value>(&raw).is_err() {
                if ns == "conversation_message_index" {
                    has_corrupt_msg_json = true;
                }
                if !derived {
                    has_authoritative_corrupt_json = true;
                }
                push_finding(
                    &mut report,
                    "corrupt_json_value",
                    Some(ns),
                    Some(rowid),
                    derived,
                );
            }
        }
    }
    {
        let blob_limit = i64::try_from(capacity.blob_max_bytes).unwrap_or(i64::MAX);
        let mut stmt = conn
            .prepare(
                "SELECT rowid, namespace, key, LENGTH(value_blob), byte_len, \
                 CASE WHEN LENGTH(value_blob) <= ?1 THEN value_blob ELSE NULL END, sha256 \
                 FROM bm_blobs",
            )
            .map_err(merr)?;
        let rows = stmt
            .query_map([blob_limit], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, Option<Vec<u8>>>(5)?,
                    r.get::<_, Vec<u8>>(6)?,
                ))
            })
            .map_err(merr)?;
        for row in rows {
            let (rowid, ns, key, actual_len_i64, byte_len, maybe_bytes, stored_sha) =
                row.map_err(merr)?;
            report.checked_blobs = report.checked_blobs.saturating_add(1);
            let actual_len = actual_len_i64.max(0) as u64;
            report.accounted_blob_bytes = report.accounted_blob_bytes.saturating_add(actual_len);
            if lookup_blob_namespace(&ns).is_none() {
                push_finding(
                    &mut report,
                    "unregistered_blob_namespace",
                    Some(ns.clone()),
                    Some(rowid),
                    false,
                );
            } else if key.is_empty()
                || key.chars().any(char::is_control)
                || enforce_logical_key_budget(capacity, &ns, &key, "verify_blob").is_err()
            {
                push_finding(
                    &mut report,
                    "invalid_blob_key",
                    Some(ns.clone()),
                    Some(rowid),
                    false,
                );
            }
            let Some(bytes) = maybe_bytes else {
                push_finding(
                    &mut report,
                    "oversized_blob_value",
                    Some(ns),
                    Some(rowid),
                    false,
                );
                continue;
            };
            if stored_sha.as_slice() != sha256_bytes(&bytes).as_slice()
                || byte_len != bytes.len() as i64
            {
                push_finding(
                    &mut report,
                    "corrupt_blob_checksum",
                    Some(ns),
                    Some(rowid),
                    false,
                );
            }
        }
        if report.accounted_blob_bytes > capacity.blob_max_bytes as u64 {
            push_finding(
                &mut report,
                "total_blob_bytes_exceed_budget",
                None,
                None,
                false,
            );
        }
    }
    {
        let mut stmt = conn
            .prepare(
                "SELECT seq, event_id, memory_space_id, subject_id, kind, payload_json \
                 FROM bm_events",
            )
            .map_err(merr)?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                ))
            })
            .map_err(merr)?;
        for row in rows {
            let (seq, col_id, col_space, col_subject, col_kind, raw) = row.map_err(merr)?;
            report.checked_events = report.checked_events.saturating_add(1);
            match serde_json::from_str::<MemoryStoreEvent>(&raw) {
                Err(_) => {
                    push_finding(&mut report, "corrupt_event_json", None, Some(seq), false);
                }
                Ok(ev) => {
                    if ev.event_id != col_id
                        || ev.scope.memory_space_id != col_space
                        || ev.scope.subject_id != col_subject
                        || ev.kind.as_str() != col_kind
                    {
                        push_finding(
                            &mut report,
                            "corrupt_event_column_mismatch",
                            None,
                            Some(seq),
                            false,
                        );
                    } else if ev.validate_current_schema(MAINT_STAGE).is_err()
                        || enforce_event_key_budget(capacity, &ev, "verify_event").is_err()
                    {
                        push_finding(
                            &mut report,
                            "invalid_event_contract",
                            None,
                            Some(seq),
                            false,
                        );
                    }
                }
            }
        }
    }

    // 2b. Verify all 26 derived DDL objects exist in sqlite_schema before querying derived tables.
    let mut existing_ddl = BTreeSet::new();
    {
        let mut stmt = conn
            .prepare("SELECT type, name FROM sqlite_schema")
            .map_err(merr)?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .map_err(merr)?;
        for row in rows {
            existing_ddl.insert(row.map_err(merr)?);
        }
    }
    let mut missing_term_table = false;
    for &(kind, name) in DERIVED_DDL_OBJECTS {
        if !existing_ddl.contains(&(kind.to_string(), name.to_string())) {
            if kind == "table" && (name == "bm_transcript_terms" || name == "bm_term_counts") {
                missing_term_table = true;
            }
            push_finding(
                &mut report,
                "missing_derived_ddl_object",
                Some(name.to_string()),
                None,
                true,
            );
        }
    }

    // 3. Check three-way inverted message term index parity (`bm_kv` <-> `bm_transcript_terms` <-> `bm_term_counts`).
    let term_mismatch: bool = if has_corrupt_msg_json || missing_term_table {
        false
    } else {
        conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM bm_kv m, json_each(CASE WHEN json_valid(m.value_json) THEN m.value_json ELSE '{}' END, '$.terms') j WHERE m.namespace = 'conversation_message_index' AND json_valid(m.value_json) AND NOT EXISTS (SELECT 1 FROM bm_transcript_terms t WHERE t.space = m.value_json ->> '$.locator.key.memory_space_id' AND t.subject = m.value_json ->> '$.locator.mounted_subject_id' AND t.term = unhex(j.value) AND t.document_key = m.key AND t.message_row = m.rowid)) \
             OR EXISTS(SELECT 1 FROM bm_transcript_terms t WHERE NOT EXISTS (SELECT 1 FROM bm_kv m, json_each(CASE WHEN json_valid(m.value_json) THEN m.value_json ELSE '{}' END, '$.terms') j WHERE m.rowid = t.message_row AND m.namespace = 'conversation_message_index' AND json_valid(m.value_json) AND m.key = t.document_key AND m.value_json ->> '$.locator.key.memory_space_id' = t.space AND m.value_json ->> '$.locator.mounted_subject_id' = t.subject AND unhex(j.value) = t.term)) \
             OR EXISTS(SELECT 1 FROM bm_term_counts c WHERE c.entries != (SELECT COUNT(*) FROM bm_transcript_terms t WHERE t.space = c.space AND t.subject = c.subject AND t.term = c.term)) \
             OR EXISTS(SELECT 1 FROM bm_transcript_terms t WHERE NOT EXISTS (SELECT 1 FROM bm_term_counts c WHERE c.space = t.space AND c.subject = t.subject AND c.term = t.term))",
            [],
            |r| r.get(0),
        )
        .map_err(merr)?
    };
    if term_mismatch {
        push_finding(
            &mut report,
            "transcript_term_index_mismatch",
            Some("conversation_message_index".to_string()),
            None,
            true,
        );
    }

    // 4. Run optional domain hook unless authoritative JSON is unparseable.
    if !has_authoritative_corrupt_json {
        if let Some(hook) = domain_hook {
            for f in hook.verify_domain(snap)? {
                push_finding(&mut report, f.stage, f.namespace, f.row_id, f.derived_index);
            }
        }
    }

    report.logical_complete = !has_authoritative_corrupt_json && report.omitted_findings == 0;
    Ok(report)
}

/// Offline read-only verification without modifying journal mode or creating `-wal` sidecars.
pub(crate) fn verify_sqlite_offline(
    config: &StoreBackendConfig,
    domain_hook: Option<&dyn DomainMaintenanceHook>,
) -> Result<SqliteVerificationReport> {
    let path = config
        .data_path()
        .ok_or_else(|| Error::config_code(MAINT_STAGE, "sqlite_path_missing"))?;
    let verified = preflight_sqlite_existing(path, SqlitePreflightMode::OfflineMaintenance)?;
    let conn = Connection::open_with_flags(
        &verified.canonical_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .map_err(merr)?;
    conn.execute_batch("PRAGMA query_only = ON;")
        .map_err(merr)?;
    verify_unchanged_identity(path, &verified)?;
    let app_id: i32 = conn
        .query_row("PRAGMA application_id", [], |r| r.get(0))
        .map_err(merr)?;
    let user_ver: u32 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .map_err(merr)?;
    if app_id != SQLITE_APPLICATION_ID || user_ver != STORE_SCHEMA_VERSION {
        return Err(Error::config_code(
            "store_schema",
            "unsupported_store_schema_version",
        ));
    }
    let meta: std::result::Result<(String, u32), _> = conn.query_row(
        "SELECT schema_id, schema_version FROM bm_meta WHERE id = 1",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    );
    match meta {
        Ok((schema_id, schema_ver))
            if schema_id == STORE_SCHEMA_ID && schema_ver == STORE_SCHEMA_VERSION => {}
        _ => {
            return Err(Error::config_code(
                "store_schema",
                "unsupported_store_schema_version",
            ));
        }
    }
    let authority = open_runtime_budget_authority(config, None, now_unix_secs())?;
    let capacity = resolve_store_capacity(&authority);
    verify_connection(&conn, capacity, domain_hook)
}

/// Rebuild derived transcript term index tables from valid `bm_kv` rows inside an active tx.
pub(crate) fn rebuild_transcript_term_indexes_in_tx(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "DELETE FROM bm_transcript_terms; DELETE FROM bm_term_counts;
         INSERT INTO bm_term_counts(space, subject, term, entries)
         SELECT m.value_json ->> '$.locator.key.memory_space_id', m.value_json ->> '$.locator.mounted_subject_id', unhex(j.value), COUNT(*)
         FROM bm_kv m, json_each(CASE WHEN json_valid(m.value_json) THEN m.value_json ELSE '{}' END, '$.terms') j
         WHERE m.namespace = 'conversation_message_index' AND json_valid(m.value_json) GROUP BY 1, 2, 3;
         INSERT INTO bm_transcript_terms(space, subject, term, document_key, channel, conversation, lifecycle, observed, message_row)
         SELECT m.value_json ->> '$.locator.key.memory_space_id', m.value_json ->> '$.locator.mounted_subject_id', unhex(j.value), m.key, m.value_json ->> '$.locator.key.channel_id', m.value_json ->> '$.locator.key.conversation_id', m.value_json ->> '$.lifecycle', substr('00000000000000000000' || (m.value_json -> '$.locator.observed_at'), -20), m.rowid
         FROM bm_kv m, json_each(CASE WHEN json_valid(m.value_json) THEN m.value_json ELSE '{}' END, '$.terms') j
         WHERE m.namespace = 'conversation_message_index' AND json_valid(m.value_json);",
    )
    .map_err(merr)?;
    Ok(())
}

/// Atomic single-transaction derived-index repair.
pub(crate) fn repair_connection_atomic(
    conn: &mut Connection,
    db_path: &Path,
    authority: &RuntimeBudgetAuthority,
    capacity: StoreCapacityBudget,
    domain_hook: Option<&dyn DomainMaintenanceHook>,
) -> Result<SqliteRepairOutcome> {
    if authority_growth_allowance(authority, db_path)? == 0 {
        return Err(cap_err());
    }
    let initial = verify_connection(conn, capacity, domain_hook)?;
    if initial.is_valid() {
        return no_repair(initial);
    }
    let only_derived = initial.physical_complete
        && initial.omitted_findings == 0
        && initial.findings.iter().all(|f| f.derived_index);
    if !only_derived
        || (domain_hook.is_none()
            && initial
                .findings
                .iter()
                .any(|f| f.stage == "corrupt_json_value"))
    {
        return no_repair(initial);
    }

    let plan: Option<WriteBatch> = if let Some(hook) = domain_hook {
        let snap = SqliteSnapshot::begin(conn)?;
        match hook.plan_domain_repairs(&snap) {
            Ok(batch) => batch,
            Err(Error::Config { .. } | Error::InvalidInput { .. }) => return no_repair(initial),
            Err(err) => return Err(err),
        }
    } else {
        None
    };

    if let Some(batch) = plan.as_ref() {
        validate_write_batch(batch, capacity)?;
    }

    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(merr)?;
    ensure_derived_ddl(&tx)?;
    tx.execute_batch("DELETE FROM bm_transcript_terms; DELETE FROM bm_term_counts;")
        .map_err(merr)?;
    if let Some(batch) = plan {
        apply_repair_batch_in_tx(&tx, capacity, batch)?;
    }
    rebuild_transcript_term_indexes_in_tx(&tx)?;
    let after = verify_connection_in_tx(&tx, capacity, domain_hook)?;
    if after.is_valid() {
        tx.commit().map_err(merr)?;
        Ok(SqliteRepairOutcome {
            repaired: true,
            verification: after,
        })
    } else {
        drop(tx);
        no_repair(after)
    }
}

fn no_repair(verification: SqliteVerificationReport) -> Result<SqliteRepairOutcome> {
    Ok(SqliteRepairOutcome {
        repaired: false,
        verification,
    })
}

fn merr(e: rusqlite::Error) -> Error {
    Error::storage(MAINT_STAGE, e)
}

fn apply_repair_batch_in_tx(
    tx: &Connection,
    capacity: StoreCapacityBudget,
    batch: WriteBatch,
) -> Result<()> {
    if batch.idempotency.is_some() {
        return Err(mcode("repair_batch_idempotency_unsupported"));
    }
    let current_gen: i64 = tx
        .query_row("SELECT generation FROM bm_meta WHERE id = 1", [], |r| {
            r.get(0)
        })
        .map_err(merr)?;
    if let Some(expected_gen) = batch.expected_generation {
        if current_gen.max(0) as u64 != expected_gen {
            return Err(Error::conflict_code(
                STORAGE_TX_STAGE,
                "concurrent_generation_conflict",
            ));
        }
    }
    verify_preconditions_in_tx(tx, &batch.preconditions)?;
    let next_gen = current_gen.saturating_add(1);
    for mutation in batch.mutations {
        match mutation {
            Mutation::PutJson {
                namespace,
                key,
                value,
            } if is_derived_transcript_query_namespace(&namespace) => {
                let raw = serde_json::to_string(&value)
                    .map_err(|e| Error::config(STORAGE_TX_STAGE, e.to_string()))?;
                tx.execute(
                    "INSERT INTO bm_kv(namespace, key, value_json, updated_seq) VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT(namespace, key) DO UPDATE SET value_json = excluded.value_json, updated_seq = excluded.updated_seq",
                    params![namespace, key, raw, next_gen],
                ).map_err(merr)?;
            }
            Mutation::DeleteJson { namespace, key }
            | Mutation::DeleteJsonIfPresent { namespace, key }
                if is_derived_transcript_query_namespace(&namespace) =>
            {
                tx.execute(
                    "DELETE FROM bm_kv WHERE namespace = ?1 AND key = ?2",
                    params![namespace, key],
                )
                .map_err(merr)?;
            }
            _ => return Err(mcode("repair_mutation_outside_derived_namespace")),
        }
    }
    let (kv_after, _, _) = read_counts(tx)?;
    if kv_after > capacity.kv_max_entries {
        return Err(budget_error(format!(
            "kv entries {kv_after} exceed {}",
            capacity.kv_max_entries
        )));
    }
    tx.execute(
        "UPDATE bm_meta SET generation = ?1 WHERE id = 1",
        params![next_gen],
    )
    .map_err(merr)?;
    Ok(())
}

struct TempFileGuard(Option<PathBuf>);

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            cleanup_sqlite_files(&path);
        }
    }
}

/// WAL-safe atomic compaction while `lifecycle_gate.write()` is held and `ReadPool` is drained.
pub(crate) fn compact_drained_store(
    writer_slot: &mut Option<Connection>,
    main_path: &Path,
    authority: &RuntimeBudgetAuthority,
    expected_store_id: [u8; 16],
    fsync: bool,
) -> Result<SqliteCompactionReport> {
    let avail = authority_growth_allowance(authority, main_path)?;
    let (before_bytes, before_wal_bytes) = observe_sqlite_file_sizes(main_path);
    if avail == 0 || before_bytes > avail {
        return Err(cap_err());
    }
    let writer = writer_slot
        .as_mut()
        .ok_or_else(|| mcode("sqlite_writer_closed"))?;

    let (busy, _, _): (i64, i64, i64) = writer
        .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .map_err(merr)?;
    if busy != 0 {
        return Err(mcode("wal_checkpoint_busy_during_compaction"));
    }
    let post_avail = authority_growth_allowance(authority, main_path)?;
    if post_avail == 0 || observe_sqlite_file_sizes(main_path).0 > post_avail {
        return Err(cap_err());
    }

    let tmp_path = sidecar_path(main_path, ".compact.tmp");
    remove_file_if_present(&tmp_path, MAINT_STAGE)?;
    let mut tmp_guard = TempFileGuard(Some(tmp_path.clone()));
    let tmp_str = tmp_path
        .to_str()
        .ok_or_else(|| Error::invalid_input(MAINT_STAGE, "compaction path must be valid UTF-8"))?;
    writer
        .execute("VACUUM INTO ?1", params![tmp_str])
        .map_err(merr)?;

    if fsync {
        File::open(&tmp_path)
            .and_then(|f| f.sync_all())
            .map_err(|e| Error::io(MAINT_STAGE, e))?;
    }
    {
        let verify_conn = Connection::open_with_flags(
            &tmp_path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )
        .map_err(merr)?;
        let ok: String = verify_conn
            .query_row("PRAGMA integrity_check(1)", [], |r| r.get(0))
            .map_err(merr)?;
        if !ok.eq_ignore_ascii_case("ok") {
            return Err(mcode("compacted_candidate_integrity_failed"));
        }
        let candidate_id: Vec<u8> = verify_conn
            .query_row("SELECT store_id FROM bm_meta WHERE id = 1", [], |r| {
                r.get(0)
            })
            .map_err(merr)?;
        if candidate_id.as_slice() != expected_store_id.as_slice() {
            return Err(mcode("compacted_candidate_store_id_mismatch"));
        }
    }

    drop(writer_slot.take());
    remove_file_if_present(&sidecar_path(main_path, "-wal"), MAINT_STAGE)?;
    remove_file_if_present(&sidecar_path(main_path, "-shm"), MAINT_STAGE)?;
    fs::rename(&tmp_path, main_path).map_err(|e| Error::io(MAINT_STAGE, e))?;
    tmp_guard.0 = None;
    remove_file_if_present(&sidecar_path(main_path, "-wal"), MAINT_STAGE)?;
    remove_file_if_present(&sidecar_path(main_path, "-shm"), MAINT_STAGE)?;

    #[cfg(unix)]
    if fsync {
        if let Some(parent) = main_path.parent() {
            File::open(parent)
                .and_then(|d| d.sync_all())
                .map_err(|e| Error::io(MAINT_STAGE, e))?;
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
