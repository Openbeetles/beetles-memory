//! Atomic SQLite `BEGIN IMMEDIATE` transactions and `ATTACH`-based streaming scope swap.

use std::collections::BTreeSet;
use std::path::Path;

use bm_core::memory::MEMORY_MUTATION_RECEIPT_NAMESPACE;
use bm_core::{Error, Result};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde_json::Value;

use crate::storage::archive::mutation_receipt_included_in_archive;
use crate::storage::backend::{
    enforce_receipt_quota, evaluate_existing_idempotency, sha256_bytes, STORAGE_TX_STAGE,
};
use crate::storage::config::{budget_error, StoreCapacityBudget};
use crate::storage::error::{
    SqliteMutationCapacity, StoreMutationBudgetReport, STORE_MEDIUM_CAPACITY_STAGE,
};
use crate::storage::schema::{
    archive_blob_namespaces, archive_json_namespaces, lookup_json_namespace, ArchiveDocumentPolicy,
    ScopedReplacePreservePolicy, STORE_SCHEMA_ID, STORE_SCHEMA_VERSION,
};
use crate::storage::sqlite::capacity::{observe_sqlite_file_sizes, volume_growth_allowance};
use crate::storage::sqlite::queries::prefix_upper_bound;
use crate::storage::types::{Mutation, Precondition, StoreSnapshot, WriteBatch, WriteCommitReport};

pub(crate) fn commit_batch(
    conn: &mut Connection,
    db_path: &Path,
    capacity: StoreCapacityBudget,
    batch: WriteBatch,
) -> Result<WriteCommitReport> {
    let available_growth = volume_growth_allowance(db_path)?;
    if available_growth == 0 {
        return Err(Error::config_code(
            STORE_MEDIUM_CAPACITY_STAGE,
            "filesystem_headroom_exhausted",
        ));
    }

    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| Error::storage(STORAGE_TX_STAGE, e))?;

    let current_gen: i64 = tx
        .query_row("SELECT generation FROM bm_meta WHERE id = 1", [], |r| {
            r.get(0)
        })
        .map_err(|e| Error::storage(STORAGE_TX_STAGE, e))?;

    // 1. Check idempotency before preconditions so exact retries succeed.
    if let Some(idem) = &batch.idempotency {
        let existing_raw: Option<String> = tx
            .query_row(
                "SELECT value_json FROM bm_kv WHERE namespace = ?1 AND key = ?2",
                params![MEMORY_MUTATION_RECEIPT_NAMESPACE, &idem.receipt_storage_key],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| Error::storage(STORAGE_TX_STAGE, e))?;
        let existing_val: Option<Value> = existing_raw
            .map(|s| serde_json::from_str(&s))
            .transpose()
            .map_err(|e| Error::config(STORAGE_TX_STAGE, format!("corrupt receipt json: {e}")))?;
        if let Some(replayed) = evaluate_existing_idempotency(existing_val.as_ref(), idem)? {
            let (kv_after, blob_bytes_after, event_rows_after) = read_counts(&tx)?;
            tx.rollback()
                .map_err(|e| Error::storage(STORAGE_TX_STAGE, e))?;
            let (main_bytes, wal_bytes) = observe_sqlite_file_sizes(db_path);
            return Ok(WriteCommitReport {
                transaction_id: batch.transaction_id,
                applied_mutations: 0,
                replayed_receipt: Some(replayed),
                generation: current_gen.max(0) as u64,
                budget: StoreMutationBudgetReport {
                    kv_entries_after: kv_after,
                    blob_bytes_after,
                    event_rows_after,
                    in_memory: None,
                    sqlite: Some(SqliteMutationCapacity {
                        main_file_bytes: main_bytes,
                        wal_file_bytes: wal_bytes,
                        available_growth_bytes: available_growth,
                    }),
                },
            });
        }
        let receipt_count: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM bm_kv WHERE namespace = ?1",
                params![MEMORY_MUTATION_RECEIPT_NAMESPACE],
                |r| r.get(0),
            )
            .map_err(|e| Error::storage(STORAGE_TX_STAGE, e))?;
        enforce_receipt_quota(receipt_count.max(0) as usize, idem)?;
    }

    // 1b. Verify optional generation guard (prevents TOCTOU races).
    if let Some(expected_gen) = batch.expected_generation {
        if current_gen.max(0) as u64 != expected_gen {
            return Err(Error::conflict_code(
                STORAGE_TX_STAGE,
                "concurrent_generation_conflict",
            ));
        }
    }

    // 2. Verify OCC preconditions.
    verify_preconditions_in_tx(&tx, &batch.preconditions)?;

    // 3. Apply mutations inside SQLite transaction (any error auto-rolls back on drop).
    let next_gen = current_gen.saturating_add(1);
    let mut applied = 0usize;

    for mutation in batch.mutations {
        match mutation {
            Mutation::PutJson {
                namespace,
                key,
                value,
            } => {
                let raw = serde_json::to_string(&value)
                    .map_err(|e| Error::config(STORAGE_TX_STAGE, e.to_string()))?;
                tx.execute(
                    "INSERT INTO bm_kv(namespace, key, value_json, updated_seq)
                     VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT(namespace, key) DO UPDATE
                     SET value_json = excluded.value_json, updated_seq = excluded.updated_seq",
                    params![namespace, key, raw, next_gen],
                )
                .map_err(|e| Error::storage(STORAGE_TX_STAGE, e))?;
                applied += 1;
            }
            Mutation::DeleteJson { namespace, key } => {
                let changed = tx
                    .execute(
                        "DELETE FROM bm_kv WHERE namespace = ?1 AND key = ?2",
                        params![namespace, key],
                    )
                    .map_err(|e| Error::storage(STORAGE_TX_STAGE, e))?;
                if changed == 0 {
                    return Err(Error::config_code(
                        STORAGE_TX_STAGE,
                        "delete_json_target_missing",
                    ));
                }
                applied += 1;
            }
            Mutation::DeleteJsonIfPresent { namespace, key } => {
                let changed = tx
                    .execute(
                        "DELETE FROM bm_kv WHERE namespace = ?1 AND key = ?2",
                        params![namespace, key],
                    )
                    .map_err(|e| Error::storage(STORAGE_TX_STAGE, e))?;
                applied += changed;
            }
            Mutation::PutBlob {
                namespace,
                key,
                bytes,
            } => {
                let digest = sha256_bytes(&bytes);
                let byte_len = bytes.len() as i64;
                tx.execute(
                    "INSERT INTO bm_blobs(namespace, key, value_blob, sha256, byte_len)
                     VALUES (?1, ?2, ?3, ?4, ?5)
                     ON CONFLICT(namespace, key) DO UPDATE
                     SET value_blob = excluded.value_blob,
                         sha256 = excluded.sha256,
                         byte_len = excluded.byte_len",
                    params![namespace, key, bytes, digest.as_slice(), byte_len],
                )
                .map_err(|e| Error::storage(STORAGE_TX_STAGE, e))?;
                applied += 1;
            }
            Mutation::DeleteBlob { namespace, key } => {
                let changed = tx
                    .execute(
                        "DELETE FROM bm_blobs WHERE namespace = ?1 AND key = ?2",
                        params![namespace, key],
                    )
                    .map_err(|e| Error::storage(STORAGE_TX_STAGE, e))?;
                if changed == 0 {
                    return Err(Error::config_code(
                        STORAGE_TX_STAGE,
                        "delete_blob_target_missing",
                    ));
                }
                applied += 1;
            }
            Mutation::DeleteBlobIfPresent { namespace, key } => {
                let changed = tx
                    .execute(
                        "DELETE FROM bm_blobs WHERE namespace = ?1 AND key = ?2",
                        params![namespace, key],
                    )
                    .map_err(|e| Error::storage(STORAGE_TX_STAGE, e))?;
                applied += changed;
            }
            Mutation::AppendEvent(ev) => {
                let payload = serde_json::to_string(&ev)
                    .map_err(|e| Error::config(STORAGE_TX_STAGE, e.to_string()))?;
                let res = tx.execute(
                    "INSERT INTO bm_events(event_id, memory_space_id, subject_id, kind, payload_json)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![
                        ev.event_id,
                        ev.scope.memory_space_id,
                        ev.scope.subject_id,
                        ev.kind_name,
                        payload
                    ],
                );
                if let Err(err) = res {
                    if let rusqlite::Error::SqliteFailure(code, _) = &err {
                        if code.code == rusqlite::ErrorCode::ConstraintViolation {
                            return Err(Error::config_code(STORAGE_TX_STAGE, "duplicate_event_id"));
                        }
                    }
                    return Err(Error::storage(STORAGE_TX_STAGE, err));
                }
                applied += 1;
            }
        }
    }

    if let Some(idem) = &batch.idempotency {
        let raw = serde_json::to_string(&idem.receipt)
            .map_err(|e| Error::config(STORAGE_TX_STAGE, e.to_string()))?;
        tx.execute(
            "INSERT INTO bm_kv(namespace, key, value_json, updated_seq)
             VALUES (?1, ?2, ?3, ?4)",
            params![
                MEMORY_MUTATION_RECEIPT_NAMESPACE,
                &idem.receipt_storage_key,
                raw,
                next_gen
            ],
        )
        .map_err(|e| Error::storage(STORAGE_TX_STAGE, e))?;
        applied += 1;
    }

    // 4. Enforce event retention cap and post-mutation capacity ceilings before commit.
    if capacity.event_log_max_items > 0 {
        tx.execute(
            "DELETE FROM bm_events WHERE seq NOT IN (
                SELECT seq FROM bm_events ORDER BY seq DESC LIMIT ?1
             )",
            params![capacity.event_log_max_items as i64],
        )
        .map_err(|e| Error::storage(STORAGE_TX_STAGE, e))?;
    }

    let (kv_after, blob_bytes_after, event_rows_after) = read_counts(&tx)?;
    if kv_after > capacity.kv_max_entries {
        return Err(budget_error(format!(
            "kv entries {} exceed {}",
            kv_after, capacity.kv_max_entries
        )));
    }
    if blob_bytes_after > capacity.blob_max_bytes {
        return Err(budget_error(format!(
            "total blob bytes {} exceed {}",
            blob_bytes_after, capacity.blob_max_bytes
        )));
    }

    tx.execute(
        "UPDATE bm_meta SET generation = ?1 WHERE id = 1",
        params![next_gen],
    )
    .map_err(|e| Error::storage(STORAGE_TX_STAGE, e))?;
    tx.commit()
        .map_err(|e| Error::storage(STORAGE_TX_STAGE, e))?;

    let (main_bytes, wal_bytes) = observe_sqlite_file_sizes(db_path);
    Ok(WriteCommitReport {
        transaction_id: batch.transaction_id,
        applied_mutations: applied,
        replayed_receipt: None,
        generation: next_gen.max(0) as u64,
        budget: StoreMutationBudgetReport {
            kv_entries_after: kv_after,
            blob_bytes_after,
            event_rows_after,
            in_memory: None,
            sqlite: Some(SqliteMutationCapacity {
                main_file_bytes: main_bytes,
                wal_file_bytes: wal_bytes,
                available_growth_bytes: available_growth,
            }),
        },
    })
}

pub(crate) fn replace_full_snapshot(
    conn: &mut Connection,
    db_path: &Path,
    capacity: StoreCapacityBudget,
    snapshot: StoreSnapshot,
) -> Result<()> {
    if snapshot.schema_id != STORE_SCHEMA_ID || snapshot.schema_version != STORE_SCHEMA_VERSION {
        return Err(Error::config_code(
            STORAGE_TX_STAGE,
            "unsupported_store_schema_version",
        ));
    }
    if volume_growth_allowance(db_path)? == 0 {
        return Err(Error::config_code(
            STORE_MEDIUM_CAPACITY_STAGE,
            "filesystem_headroom_exhausted",
        ));
    }
    let kv_count: usize = snapshot
        .json
        .values()
        .map(std::collections::BTreeMap::len)
        .sum();
    if kv_count > capacity.kv_max_entries {
        return Err(budget_error(format!(
            "snapshot kv entries {} exceed {}",
            kv_count, capacity.kv_max_entries
        )));
    }
    let total_blob_bytes: usize = snapshot
        .blobs
        .values()
        .flat_map(|m| m.values())
        .map(Vec::len)
        .sum();
    if total_blob_bytes > capacity.blob_max_bytes {
        return Err(budget_error(format!(
            "snapshot blob bytes {} exceed {}",
            total_blob_bytes, capacity.blob_max_bytes
        )));
    }
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| Error::storage(STORAGE_TX_STAGE, e))?;
    let next_gen: i64 = tx
        .query_row("SELECT generation + 1 FROM bm_meta WHERE id = 1", [], |r| {
            r.get(0)
        })
        .map_err(|e| Error::storage(STORAGE_TX_STAGE, e))?;

    tx.execute_batch("DELETE FROM bm_kv; DELETE FROM bm_blobs; DELETE FROM bm_events;")
        .map_err(|e| Error::storage(STORAGE_TX_STAGE, e))?;

    for (ns, entries) in snapshot.json {
        for (k, v) in entries {
            let raw = serde_json::to_string(&v)
                .map_err(|e| Error::config(STORAGE_TX_STAGE, e.to_string()))?;
            tx.execute(
                "INSERT INTO bm_kv(namespace, key, value_json, updated_seq) VALUES (?1, ?2, ?3, ?4)",
                params![ns, k, raw, next_gen],
            )
            .map_err(|e| Error::storage(STORAGE_TX_STAGE, e))?;
        }
    }
    for (ns, entries) in snapshot.blobs {
        for (k, bytes) in entries {
            let digest = sha256_bytes(&bytes);
            tx.execute(
                "INSERT INTO bm_blobs(namespace, key, value_blob, sha256, byte_len)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![ns, k, bytes, digest.as_slice(), bytes.len() as i64],
            )
            .map_err(|e| Error::storage(STORAGE_TX_STAGE, e))?;
        }
    }
    for ev in snapshot.events {
        let payload = serde_json::to_string(&ev)
            .map_err(|e| Error::config(STORAGE_TX_STAGE, e.to_string()))?;
        tx.execute(
            "INSERT INTO bm_events(event_id, memory_space_id, subject_id, kind, payload_json)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                ev.event_id,
                ev.scope.memory_space_id,
                ev.scope.subject_id,
                ev.kind_name,
                payload
            ],
        )
        .map_err(|e| Error::storage(STORAGE_TX_STAGE, e))?;
    }
    tx.execute(
        "UPDATE bm_meta SET generation = ?1 WHERE id = 1",
        params![next_gen],
    )
    .map_err(|e| Error::storage(STORAGE_TX_STAGE, e))?;
    tx.commit()
        .map_err(|e| Error::storage(STORAGE_TX_STAGE, e))?;
    Ok(())
}

struct DetachGuard<'a> {
    conn: &'a mut Connection,
    active: bool,
}

impl<'a> DetachGuard<'a> {
    fn attach(conn: &'a mut Connection, staged_str: &str) -> Result<Self> {
        conn.execute("ATTACH DATABASE ?1 AS staged", params![staged_str])
            .map_err(|e| Error::storage(STORAGE_TX_STAGE, e))?;
        Ok(Self { conn, active: true })
    }

    fn detach(mut self) -> Result<()> {
        self.active = false;
        self.conn
            .execute_batch("DETACH DATABASE staged")
            .map_err(|e| Error::storage(STORAGE_TX_STAGE, e))
    }
}

impl Drop for DetachGuard<'_> {
    fn drop(&mut self) {
        if self.active {
            let _ = self.conn.execute_batch("DETACH DATABASE staged");
        }
    }
}

/// Streaming scope replacement from a staged SQLite database.
///
/// Strictly executes `ATTACH DATABASE` OUTSIDE any transaction, runs `BEGIN IMMEDIATE`
/// to verify staged schema, `expected_generation`, and budgets while swapping rows atomically,
/// commits/rolls back, and always executes `DETACH DATABASE` via an RAII `DetachGuard`.
pub(crate) fn replace_scope_via_attach(
    conn: &mut Connection,
    main_db_path: &Path,
    capacity: StoreCapacityBudget,
    staged_db_path: &Path,
    key_prefix: &str,
    include_private: bool,
    expected_generation: u64,
) -> Result<u64> {
    if volume_growth_allowance(main_db_path)? == 0 {
        return Err(Error::config_code(
            STORE_MEDIUM_CAPACITY_STAGE,
            "filesystem_headroom_exhausted",
        ));
    }
    let staged_str = staged_db_path.to_str().ok_or_else(|| {
        Error::invalid_input(STORAGE_TX_STAGE, "staged archive path must be valid UTF-8")
    })?;
    let guard = DetachGuard::attach(conn, staged_str)?;

    let result = (|| -> Result<u64> {
        let tx = guard
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| Error::storage(STORAGE_TX_STAGE, e))?;
        let (staged_schema_id, staged_schema_version): (String, u32) = tx
            .query_row(
                "SELECT schema_id, schema_version FROM staged.bm_meta WHERE id = 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(|_| {
                Error::config_code(STORAGE_TX_STAGE, "unsupported_staged_archive_schema")
            })?;
        if staged_schema_id != STORE_SCHEMA_ID || staged_schema_version != STORE_SCHEMA_VERSION {
            return Err(Error::config_code(
                STORAGE_TX_STAGE,
                "unsupported_staged_archive_schema",
            ));
        }

        let current_gen: i64 = tx
            .query_row("SELECT generation FROM bm_meta WHERE id = 1", [], |r| {
                r.get(0)
            })
            .map_err(|e| Error::storage(STORAGE_TX_STAGE, e))?;
        if current_gen.max(0) as u64 != expected_generation {
            return Err(Error::conflict_code(
                STORAGE_TX_STAGE,
                "archive_import_concurrent_generation_conflict",
            ));
        }

        let upper = if key_prefix.is_empty() {
            None
        } else {
            prefix_upper_bound(key_prefix)
        };
        let next_gen = current_gen.saturating_add(1);

        for ns in archive_json_namespaces() {
            let Some(spec) = lookup_json_namespace(ns) else {
                continue;
            };
            if spec.preserve_policy == ScopedReplacePreservePolicy::AlwaysPreserveLocal {
                continue;
            }
            if !include_private && spec.archive_policy.requires_private_archive() {
                continue;
            }
            if spec.preserve_policy == ScopedReplacePreservePolicy::PreserveWhenOmitted {
                let staged_has: bool = tx
                    .query_row(
                        "SELECT EXISTS(
                            SELECT 1 FROM staged.bm_kv
                            WHERE namespace = ?1 AND key >= ?2 AND (?3 IS NULL OR key < ?3)
                            LIMIT 1
                         )",
                        params![ns, key_prefix, upper],
                        |r| r.get(0),
                    )
                    .map_err(|e| Error::storage(STORAGE_TX_STAGE, e))?;
                if !staged_has {
                    continue;
                }
            }
            if spec.archive_policy == ArchiveDocumentPolicy::ByMutationOperationKind {
                let mut main_rows = Vec::new();
                {
                    let mut stmt = tx
                        .prepare(
                            "SELECT key, value_json FROM main.bm_kv
                             WHERE namespace = ?1 AND key >= ?2 AND (?3 IS NULL OR key < ?3)",
                        )
                        .map_err(|e| Error::storage(STORAGE_TX_STAGE, e))?;
                    let rows = stmt
                        .query_map(params![ns, key_prefix, upper], |r| {
                            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                        })
                        .map_err(|e| Error::storage(STORAGE_TX_STAGE, e))?;
                    for row in rows {
                        main_rows.push(row.map_err(|e| Error::storage(STORAGE_TX_STAGE, e))?);
                    }
                }
                let mut preserved_receipt_keys = BTreeSet::new();
                for (k, raw) in main_rows {
                    let val: Value = serde_json::from_str(&raw)
                        .map_err(|e| Error::config(STORAGE_TX_STAGE, e.to_string()))?;
                    if mutation_receipt_included_in_archive(&val, include_private)? {
                        tx.execute(
                            "DELETE FROM main.bm_kv WHERE namespace = ?1 AND key = ?2",
                            params![ns, k],
                        )
                        .map_err(|e| Error::storage(STORAGE_TX_STAGE, e))?;
                    } else {
                        preserved_receipt_keys.insert(k);
                    }
                }
                let mut staged_rows = Vec::new();
                {
                    let mut stmt = tx
                        .prepare(
                            "SELECT key, value_json FROM staged.bm_kv
                             WHERE namespace = ?1 AND key >= ?2 AND (?3 IS NULL OR key < ?3)",
                        )
                        .map_err(|e| Error::storage(STORAGE_TX_STAGE, e))?;
                    let rows = stmt
                        .query_map(params![ns, key_prefix, upper], |r| {
                            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                        })
                        .map_err(|e| Error::storage(STORAGE_TX_STAGE, e))?;
                    for row in rows {
                        staged_rows.push(row.map_err(|e| Error::storage(STORAGE_TX_STAGE, e))?);
                    }
                }
                for (k, raw) in staged_rows {
                    if preserved_receipt_keys.contains(&k) {
                        return Err(Error::config(
                            STORAGE_TX_STAGE,
                            format!("cannot overwrite preserved local mutation receipt {k}"),
                        ));
                    }
                    let val: Value = serde_json::from_str(&raw)
                        .map_err(|e| Error::config(STORAGE_TX_STAGE, e.to_string()))?;
                    if !mutation_receipt_included_in_archive(&val, include_private)? {
                        return Err(Error::config(
                            STORAGE_TX_STAGE,
                            format!("protected or private staged receipt {k} cannot be imported"),
                        ));
                    }
                    tx.execute(
                        "INSERT INTO main.bm_kv(namespace, key, value_json, updated_seq)
                         VALUES (?1, ?2, ?3, ?4)",
                        params![ns, k, raw, next_gen],
                    )
                    .map_err(|e| Error::storage(STORAGE_TX_STAGE, e))?;
                }
                continue;
            }
            tx.execute(
                "DELETE FROM main.bm_kv
                 WHERE namespace = ?1 AND key >= ?2 AND (?3 IS NULL OR key < ?3)",
                params![ns, key_prefix, upper],
            )
            .map_err(|e| Error::storage(STORAGE_TX_STAGE, e))?;
            tx.execute(
                "INSERT INTO main.bm_kv(namespace, key, value_json, updated_seq)
                 SELECT namespace, key, value_json, ?4
                 FROM staged.bm_kv
                 WHERE namespace = ?1 AND key >= ?2 AND (?3 IS NULL OR key < ?3)",
                params![ns, key_prefix, upper, next_gen],
            )
            .map_err(|e| Error::storage(STORAGE_TX_STAGE, e))?;
        }

        for ns in archive_blob_namespaces() {
            if !include_private
                && crate::storage::schema::lookup_blob_namespace(ns)
                    .is_some_and(|s| s.archive_policy.requires_private_archive())
            {
                continue;
            }
            tx.execute(
                "DELETE FROM main.bm_blobs
                 WHERE namespace = ?1 AND key >= ?2 AND (?3 IS NULL OR key < ?3)",
                params![ns, key_prefix, upper],
            )
            .map_err(|e| Error::storage(STORAGE_TX_STAGE, e))?;
            tx.execute(
                "INSERT INTO main.bm_blobs(namespace, key, value_blob, sha256, byte_len)
                 SELECT namespace, key, value_blob, sha256, byte_len
                 FROM staged.bm_blobs
                 WHERE namespace = ?1 AND key >= ?2 AND (?3 IS NULL OR key < ?3)",
                params![ns, key_prefix, upper],
            )
            .map_err(|e| Error::storage(STORAGE_TX_STAGE, e))?;
        }

        let (kv_after, blob_bytes_after, _events_after) = read_counts(&tx)?;
        if kv_after > capacity.kv_max_entries {
            return Err(budget_error(format!(
                "staged archive kv entries {} exceed {}",
                kv_after, capacity.kv_max_entries
            )));
        }
        if blob_bytes_after > capacity.blob_max_bytes {
            return Err(budget_error(format!(
                "staged archive blob bytes {} exceed {}",
                blob_bytes_after, capacity.blob_max_bytes
            )));
        }

        tx.execute(
            "UPDATE main.bm_meta SET generation = ?1 WHERE id = 1",
            params![next_gen],
        )
        .map_err(|e| Error::storage(STORAGE_TX_STAGE, e))?;
        tx.commit()
            .map_err(|e| Error::storage(STORAGE_TX_STAGE, e))?;
        Ok(next_gen.max(0) as u64)
    })();

    let detach_res = guard.detach();
    match (result, detach_res) {
        (Ok(gen), Ok(())) => Ok(gen),
        (Err(err), _) => Err(err),
        (Ok(_), Err(detach_err)) => Err(detach_err),
    }
}

pub(super) fn verify_preconditions_in_tx(
    tx: &Connection,
    preconditions: &[Precondition],
) -> Result<()> {
    for pre in preconditions {
        match pre {
            Precondition::JsonAbsent { namespace, key } => {
                let exists: bool = tx
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM bm_kv WHERE namespace = ?1 AND key = ?2)",
                        params![namespace, key],
                        |r| r.get(0),
                    )
                    .map_err(|e| Error::storage(STORAGE_TX_STAGE, e))?;
                if exists {
                    return Err(Error::conflict_code(
                        STORAGE_TX_STAGE,
                        "precondition_json_not_absent",
                    ));
                }
            }
            Precondition::JsonExact {
                namespace,
                key,
                expected,
            } => {
                let raw: Option<String> = tx
                    .query_row(
                        "SELECT value_json FROM bm_kv WHERE namespace = ?1 AND key = ?2",
                        params![namespace, key],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(|e| Error::storage(STORAGE_TX_STAGE, e))?;
                let actual: Option<Value> = raw
                    .map(|s| serde_json::from_str(&s))
                    .transpose()
                    .map_err(|e| Error::config(STORAGE_TX_STAGE, e.to_string()))?;
                if actual.as_ref() != Some(expected) {
                    return Err(Error::conflict_code(
                        STORAGE_TX_STAGE,
                        "precondition_json_mismatch",
                    ));
                }
            }
            Precondition::JsonPrefixCount {
                namespace,
                prefix,
                expected_count,
            } => {
                let upper = if prefix.is_empty() {
                    None
                } else {
                    prefix_upper_bound(prefix)
                };
                let count: i64 = tx
                    .query_row(
                        "SELECT COUNT(*) FROM bm_kv
                         WHERE namespace = ?1 AND key >= ?2 AND (?3 IS NULL OR key < ?3)",
                        params![namespace, prefix, upper],
                        |r| r.get(0),
                    )
                    .map_err(|e| Error::storage(STORAGE_TX_STAGE, e))?;
                if count.max(0) as usize != *expected_count {
                    return Err(Error::conflict_code(
                        STORAGE_TX_STAGE,
                        "precondition_prefix_count_mismatch",
                    ));
                }
            }
            Precondition::BlobAbsent { namespace, key } => {
                let exists: bool = tx
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM bm_blobs WHERE namespace = ?1 AND key = ?2)",
                        params![namespace, key],
                        |r| r.get(0),
                    )
                    .map_err(|e| Error::storage(STORAGE_TX_STAGE, e))?;
                if exists {
                    return Err(Error::conflict_code(
                        STORAGE_TX_STAGE,
                        "precondition_blob_not_absent",
                    ));
                }
            }
            Precondition::BlobExactSha256 {
                namespace,
                key,
                expected_sha256,
            } => {
                let actual: Option<Vec<u8>> = tx
                    .query_row(
                        "SELECT sha256 FROM bm_blobs WHERE namespace = ?1 AND key = ?2",
                        params![namespace, key],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(|e| Error::storage(STORAGE_TX_STAGE, e))?;
                if actual.as_deref() != Some(expected_sha256.as_slice()) {
                    return Err(Error::conflict_code(
                        STORAGE_TX_STAGE,
                        "precondition_blob_digest_mismatch",
                    ));
                }
            }
        }
    }
    Ok(())
}

pub(super) fn read_counts(tx: &Connection) -> Result<(usize, usize, usize)> {
    let kv: i64 = tx
        .query_row("SELECT COUNT(*) FROM bm_kv", [], |r| r.get(0))
        .map_err(|e| Error::storage(STORAGE_TX_STAGE, e))?;
    let blob_bytes: i64 = tx
        .query_row("SELECT COALESCE(SUM(byte_len), 0) FROM bm_blobs", [], |r| {
            r.get(0)
        })
        .map_err(|e| Error::storage(STORAGE_TX_STAGE, e))?;
    let events: i64 = tx
        .query_row("SELECT COUNT(*) FROM bm_events", [], |r| r.get(0))
        .map_err(|e| Error::storage(STORAGE_TX_STAGE, e))?;
    Ok((
        kv.max(0) as usize,
        blob_bytes.max(0) as usize,
        events.max(0) as usize,
    ))
}
