//! SQLite `ATTACH`-based exact-address atomic streaming scope swap.

use std::path::Path;

use bm_core::budget::RuntimeBudgetAuthority;
use bm_core::{Error, Result};
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use serde_json::Value;

use crate::storage::archive::{
    mutation_receipt_included_in_archive, per_document_json_included_in_archive,
    validate_archive_blob_namespace, validate_archive_json_namespace,
};
use crate::storage::backend::STORAGE_TX_STAGE;
use crate::storage::config::{budget_error, StoreCapacityBudget};
use crate::storage::error::STORE_MEDIUM_CAPACITY_STAGE;
use crate::storage::schema::{
    ArchiveDocumentPolicy, ScopedReplacePreservePolicy, STORE_SCHEMA_ID, STORE_SCHEMA_VERSION,
    SUBJECT_AUTHORITY_NAMESPACE, TRANSCRIPT_QUERY_KEYRING_NAMESPACE,
};
use crate::storage::sqlite::capacity::{authority_growth_allowance, observe_sqlite_disk_bytes};
use crate::storage::sqlite::tx::read_counts;

const PROCEDURAL_SOURCE_DEPENDENTS_NS: &str = "procedural_source_dependents";
const PROCEDURAL_SUBJECT_VALIDITY_NS: &str = "procedural_subject_validity_roots";
const PROCEDURAL_FEEDBACK_JOBS_NS: &str = "procedural_feedback_jobs";

fn serr(e: rusqlite::Error) -> Error {
    Error::storage(STORAGE_TX_STAGE, e)
}

fn cerr(e: impl std::fmt::Display) -> Error {
    Error::config(STORAGE_TX_STAGE, e.to_string())
}

/// Exact-address swap plan committed atomically against a staged SQLite database.
/// Callers must filter `delete_event_ids` to scope-owned, non-protected, disclosed events.
pub(crate) struct ExactScopeSwapSpec<'a> {
    pub include_private: bool,
    pub expected_generation: u64,
    pub expected_subject_authority: Option<(String, Value)>,
    pub delete_json: &'a [(String, String)],
    pub delete_blobs: &'a [(String, String)],
    pub delete_event_ids: &'a [String],
    pub extra_derived_json: &'a [(String, String, Value)],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ExactScopeSwapReport {
    pub deleted_json: usize,
    pub inserted_json: usize,
    pub deleted_blobs: usize,
    pub inserted_blobs: usize,
    pub deleted_events: usize,
    pub inserted_events: usize,
    pub generation: u64,
}

struct DetachGuard<'a> {
    conn: &'a mut Connection,
    active: bool,
}

impl<'a> DetachGuard<'a> {
    fn attach(conn: &'a mut Connection, staged: &str) -> Result<Self> {
        conn.execute("ATTACH DATABASE ?1 AS staged", params![staged])
            .map_err(serr)?;
        Ok(Self { conn, active: true })
    }

    fn detach(mut self) -> Result<()> {
        self.active = false;
        self.conn
            .execute_batch("DETACH DATABASE staged")
            .map_err(serr)
    }
}

impl Drop for DetachGuard<'_> {
    fn drop(&mut self) {
        if self.active {
            let _ = self.conn.execute_batch("DETACH DATABASE staged");
        }
    }
}

fn check_archive_headroom(
    authority: &RuntimeBudgetAuthority,
    main_db_path: &Path,
    required_bytes: u64,
) -> Result<()> {
    let avail = authority_growth_allowance(authority, main_db_path)?;
    if avail == 0 || required_bytes > avail {
        return Err(Error::config_code(
            STORE_MEDIUM_CAPACITY_STAGE,
            "filesystem_headroom_exhausted",
        ));
    }
    Ok(())
}

fn with_staged_attach_tx<T>(
    conn: &mut Connection,
    main_db_path: &Path,
    authority: &RuntimeBudgetAuthority,
    capacity: StoreCapacityBudget,
    staged_db_path: &Path,
    expected_generation: u64,
    before_publish: impl FnOnce() -> Result<()>,
    apply: impl FnOnce(&Transaction<'_>, i64) -> Result<T>,
) -> Result<(T, u64)> {
    let staged_bytes = observe_sqlite_disk_bytes(staged_db_path);
    let disk_before = observe_sqlite_disk_bytes(main_db_path);
    check_archive_headroom(authority, main_db_path, staged_bytes)?;
    let staged_str = staged_db_path.to_str().ok_or_else(|| {
        Error::invalid_input(STORAGE_TX_STAGE, "staged archive path must be valid UTF-8")
    })?;
    let guard = DetachGuard::attach(conn, staged_str)?;
    let result = (|| -> Result<(T, u64)> {
        let tx = guard
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(serr)?;
        let (sid, sver): (String, u32) = tx
            .query_row(
                "SELECT schema_id, schema_version FROM staged.bm_meta WHERE id = 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(|_| {
                Error::config_code(STORAGE_TX_STAGE, "unsupported_staged_archive_schema")
            })?;
        if sid != STORE_SCHEMA_ID || sver != STORE_SCHEMA_VERSION {
            return Err(Error::config_code(
                STORAGE_TX_STAGE,
                "unsupported_staged_archive_schema",
            ));
        }
        let current_gen: i64 = tx
            .query_row("SELECT generation FROM bm_meta WHERE id = 1", [], |r| {
                r.get(0)
            })
            .map_err(serr)?;
        if current_gen.max(0) as u64 != expected_generation {
            return Err(Error::conflict_code(
                STORAGE_TX_STAGE,
                "archive_import_concurrent_generation_conflict",
            ));
        }
        let next_gen = current_gen.saturating_add(1);
        let out = apply(&tx, next_gen)?;
        let (kv_after, blob_bytes_after, _) = read_counts(&tx)?;
        if kv_after > capacity.kv_max_entries {
            return Err(budget_error(format!(
                "staged archive kv entries {kv_after} exceed {}",
                capacity.kv_max_entries
            )));
        }
        if blob_bytes_after > capacity.blob_max_bytes {
            return Err(budget_error(format!(
                "staged archive blob bytes {blob_bytes_after} exceed {}",
                capacity.blob_max_bytes
            )));
        }
        tx.execute(
            "UPDATE main.bm_meta SET generation = ?1 WHERE id = 1",
            params![next_gen],
        )
        .map_err(serr)?;
        before_publish()?;
        let already_spilled = observe_sqlite_disk_bytes(main_db_path).saturating_sub(disk_before);
        check_archive_headroom(
            authority,
            main_db_path,
            staged_bytes.saturating_sub(already_spilled),
        )?;
        tx.commit().map_err(serr)?;
        Ok((out, next_gen.max(0) as u64))
    })();
    let detach_res = guard.detach();
    match (result, detach_res) {
        (Ok(val), Ok(())) => Ok(val),
        (Err(err), _) => Err(err),
        (Ok(_), Err(detach_err)) => Err(detach_err),
    }
}

fn read_kv_rows(
    tx: &Transaction<'_>,
    sql: &str,
    p: impl rusqlite::Params,
) -> Result<Vec<(String, String)>> {
    let mut stmt = tx.prepare(sql).map_err(serr)?;
    let out = stmt
        .query_map(p, |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(serr)?
        .map(|r| r.map_err(serr))
        .collect();
    out
}

fn check_receipt_value(raw: &str, key: &str, include_private: bool, msg: &str) -> Result<()> {
    let val: Value = serde_json::from_str(raw).map_err(cerr)?;
    if !mutation_receipt_included_in_archive(&val, include_private)? {
        return Err(Error::config(STORAGE_TX_STAGE, format!("{msg} {key}")));
    }
    Ok(())
}

fn query_distinct_namespaces(tx: &Transaction<'_>, table: &str) -> Result<Vec<String>> {
    let sql = format!("SELECT DISTINCT namespace FROM {table} ORDER BY namespace ASC");
    let mut stmt = tx.prepare(&sql).map_err(serr)?;
    let out = stmt
        .query_map([], |r| r.get(0))
        .map_err(serr)?
        .map(|r| r.map_err(serr))
        .collect();
    out
}

/// Exact-address streaming scope replacement from a pre-validated staged SQLite database.
/// Uses plain `INSERT` (never `OR REPLACE`) so surviving sibling or protected rows cannot be
/// overwritten even if the caller's delete set had a bug.
#[cfg(test)]
pub(crate) fn replace_exact_scope_via_attach(
    conn: &mut Connection,
    main_db_path: &Path,
    authority: &RuntimeBudgetAuthority,
    capacity: StoreCapacityBudget,
    staged_db_path: &Path,
    spec: &ExactScopeSwapSpec<'_>,
) -> Result<ExactScopeSwapReport> {
    replace_exact_scope_via_attach_with_guard(
        conn,
        main_db_path,
        authority,
        capacity,
        staged_db_path,
        spec,
        || Ok(()),
    )
}

pub(crate) fn replace_exact_scope_via_attach_with_guard(
    conn: &mut Connection,
    main_db_path: &Path,
    authority: &RuntimeBudgetAuthority,
    capacity: StoreCapacityBudget,
    staged_db_path: &Path,
    spec: &ExactScopeSwapSpec<'_>,
    before_publish: impl FnOnce() -> Result<()>,
) -> Result<ExactScopeSwapReport> {
    let (mut report, generation) = with_staged_attach_tx(
        conn,
        main_db_path,
        authority,
        capacity,
        staged_db_path,
        spec.expected_generation,
        before_publish,
        |tx, next_gen| {
            if let Some((auth_key, expected_val)) = &spec.expected_subject_authority {
                let live_val = tx
                    .query_row(
                        "SELECT value_json FROM main.bm_kv WHERE namespace = ?1 AND key = ?2",
                        params![SUBJECT_AUTHORITY_NAMESPACE, auth_key],
                        |r| r.get::<_, String>(0),
                    )
                    .optional()
                    .map_err(serr)?
                    .map(|raw| serde_json::from_str::<Value>(&raw).map_err(cerr))
                    .transpose()?;
                if live_val.as_ref() != Some(expected_val) {
                    return Err(Error::conflict_code(
                        STORAGE_TX_STAGE,
                        "stale_subject_authority",
                    ));
                }
            }
            let mut deleted_json = 0usize;
            for (ns, key) in spec.delete_json {
                let ns_spec = validate_archive_json_namespace(ns, spec.include_private)?;
                if ns_spec.preserve_policy == ScopedReplacePreservePolicy::AlwaysPreserveLocal {
                    return Err(Error::config(
                        STORAGE_TX_STAGE,
                        format!("cannot delete always-preserved local namespace {ns}/{key}"),
                    ));
                }
                if ns_spec.archive_policy == ArchiveDocumentPolicy::ByMutationOperationKind
                    || (ns_spec.archive_policy.is_per_document_privacy() && !spec.include_private)
                {
                    if let Some(raw) = tx
                        .query_row(
                            "SELECT value_json FROM main.bm_kv WHERE namespace = ?1 AND key = ?2",
                            params![ns, key],
                            |r| r.get::<_, String>(0),
                        )
                        .optional()
                        .map_err(serr)?
                    {
                        if ns_spec.archive_policy.is_per_document_privacy() {
                            let val: Value = serde_json::from_str(&raw).map_err(cerr)?;
                            if !per_document_json_included_in_archive(ns, &val, false)? {
                                return Err(Error::config(
                                    STORAGE_TX_STAGE,
                                    format!("cannot delete preserved private document {ns}/{key}"),
                                ));
                            }
                        } else {
                            check_receipt_value(
                                &raw,
                                key,
                                spec.include_private,
                                "cannot delete preserved local mutation receipt",
                            )?;
                        }
                    }
                }
                deleted_json += tx
                    .execute(
                        "DELETE FROM main.bm_kv WHERE namespace = ?1 AND key = ?2",
                        params![ns, key],
                    )
                    .map_err(serr)?;
            }
            for ns in query_distinct_namespaces(tx, "staged.bm_kv")? {
                let ns_spec = validate_archive_json_namespace(&ns, spec.include_private)?;
                let is_receipt =
                    ns_spec.archive_policy == ArchiveDocumentPolicy::ByMutationOperationKind;
                let is_per_doc =
                    ns_spec.archive_policy.is_per_document_privacy() && !spec.include_private;
                if is_receipt || is_per_doc {
                    let rows = read_kv_rows(
                        tx,
                        "SELECT key, value_json FROM staged.bm_kv WHERE namespace = ?1",
                        params![&ns],
                    )?;
                    for (k, raw) in rows {
                        let exists: bool = tx
                            .query_row(
                                "SELECT EXISTS(SELECT 1 FROM main.bm_kv WHERE namespace = ?1 AND key = ?2)",
                                params![&ns, &k],
                                |r| r.get(0),
                            )
                            .map_err(serr)?;
                        if exists {
                            return Err(Error::config(
                                STORAGE_TX_STAGE,
                                format!("cannot overwrite preserved local document {ns}/{k}"),
                            ));
                        }
                        if is_per_doc {
                            let val: Value = serde_json::from_str(&raw).map_err(cerr)?;
                            if !per_document_json_included_in_archive(&ns, &val, false)? {
                                return Err(Error::config(
                                    STORAGE_TX_STAGE,
                                    format!("private staged document {ns}/{k} cannot be imported"),
                                ));
                            }
                        } else {
                            check_receipt_value(
                                &raw,
                                &k,
                                spec.include_private,
                                "protected or private staged receipt cannot be imported:",
                            )?;
                        }
                    }
                }
            }
            let inserted_json = tx
                .execute(
                    "INSERT INTO main.bm_kv(namespace, key, value_json, updated_seq)
                     SELECT namespace, key, value_json, ?1 FROM staged.bm_kv",
                    params![next_gen],
                )
                .map_err(serr)?;
            for (ns, key, val) in spec.extra_derived_json {
                let allowed = matches!(
                    ns.as_str(),
                    PROCEDURAL_SOURCE_DEPENDENTS_NS
                        | PROCEDURAL_SUBJECT_VALIDITY_NS
                        | PROCEDURAL_FEEDBACK_JOBS_NS
                ) || (ns == TRANSCRIPT_QUERY_KEYRING_NAMESPACE
                    && spec.include_private);
                if !allowed {
                    return Err(Error::config(
                        STORAGE_TX_STAGE,
                        format!("namespace {ns} is not permitted in extra_derived_json"),
                    ));
                }
                let raw = serde_json::to_string(val).map_err(cerr)?;
                tx.execute(
                    "INSERT INTO main.bm_kv(namespace, key, value_json, updated_seq)
                     VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT(namespace, key) DO UPDATE
                     SET value_json = excluded.value_json, updated_seq = excluded.updated_seq",
                    params![ns, key, raw, next_gen],
                )
                .map_err(serr)?;
            }
            let mut deleted_blobs = 0usize;
            for (ns, key) in spec.delete_blobs {
                validate_archive_blob_namespace(ns, spec.include_private)?;
                deleted_blobs += tx
                    .execute(
                        "DELETE FROM main.bm_blobs WHERE namespace = ?1 AND key = ?2",
                        params![ns, key],
                    )
                    .map_err(serr)?;
            }
            for ns in query_distinct_namespaces(tx, "staged.bm_blobs")? {
                validate_archive_blob_namespace(&ns, spec.include_private)?;
            }
            let inserted_blobs = tx
                .execute(
                    "INSERT INTO main.bm_blobs(namespace, key, value_blob, sha256, byte_len)
                     SELECT namespace, key, value_blob, sha256, byte_len FROM staged.bm_blobs",
                    [],
                )
                .map_err(serr)?;
            let mut deleted_events = 0usize;
            for event_id in spec.delete_event_ids {
                deleted_events += tx
                    .execute(
                        "DELETE FROM main.bm_events WHERE event_id = ?1",
                        params![event_id],
                    )
                    .map_err(serr)?;
            }
            let inserted_events = tx
                .execute(
                    "INSERT INTO main.bm_events(event_id, memory_space_id, subject_id, kind, payload_json)
                     SELECT event_id, memory_space_id, subject_id, kind, payload_json
                     FROM staged.bm_events ORDER BY seq ASC",
                    [],
                )
                .map_err(|e| match &e {
                    rusqlite::Error::SqliteFailure(err, _)
                        if err.code == rusqlite::ErrorCode::ConstraintViolation =>
                    {
                        Error::conflict_code(STORAGE_TX_STAGE, "archive_event_id_conflict")
                    }
                    _ => serr(e),
                })?;
            Ok(ExactScopeSwapReport {
                deleted_json,
                inserted_json,
                deleted_blobs,
                inserted_blobs,
                deleted_events,
                inserted_events,
                generation: 0,
            })
        },
    )?;
    report.generation = generation;
    Ok(report)
}
