#[allow(unused_imports)]
use bm_core::compact_runtime::CompactBTreeExt;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::OpenOptions;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(feature = "nonproduction-replay-harness")]
use std::io::{Read, Write};
#[cfg(feature = "nonproduction-replay-harness")]
use std::net::TcpStream;
#[cfg(unix)]
use std::os::unix::fs::MetadataExt as _;

use bm_core::{Error, Result};
use rusqlite::{params, Connection, ErrorCode, OpenFlags, OptionalExtension, TransactionBehavior};
use serde_json::Value;

#[cfg(feature = "nonproduction-replay-harness")]
use crate::enforce_event_key_budget;
use crate::store_internal::snapshot::StoreSnapshotBlob;
#[cfg(feature = "nonproduction-replay-harness")]
use crate::store_internal::transaction::{
    read_consistent_from_state, validate_restore_post_image_blob_bytes,
};
use crate::StoreSnapshotJsonDoc;
#[cfg(feature = "nonproduction-replay-harness")]
use crate::StoreSnapshotReplaceReport;
use crate::{
    enforce_logical_key_budget, store_budget_error,
    store_internal::platform::StoreOpenPreflight,
    store_internal::transaction::{
        apply_transaction, read_bounded_known_keys_from_parts,
        scoped_projection_dependency_addresses, scoped_projection_root_addresses,
        validate_immutable_read_session_capacity, validate_scoped_projection_post_image,
        BackendTransactionState, StoreAdmissionAuthority, StoreBackendUsage,
        StoreBoundedKnownBlobRead, StoreBoundedKnownJsonRead, StoreBoundedKnownKeyReadResult,
        StoreImmutableReadSession, StoreReadReceipt, StoreReadSessionState,
        StoreTransactionAdmission, StoreTransactionContext,
    },
    MemoryStoreEvent, StoreBackendConfig, StoreCapacityBudget, StoreEngine, StoreEngineMutation,
    StoreEventLog, StoreMetricEventSourceRead, StoreSchemaManifest, StoreTransactionReport,
    StoreTransactionRequest, STORE_SCHEMA_ID, STORE_SCHEMA_VERSION,
};

#[cfg(feature = "nonproduction-replay-harness")]
use crate::{StoreConsistentReadRequest, StoreConsistentReadResult};

pub struct SqliteStoreEngine {
    capacity: StoreCapacityBudget,
    admission_authority: StoreAdmissionAuthority,
    connection: atomic_turn_batch::StoreConnection,
    pub(crate) soul_certificate: super::subject_soul::StoreOpenClosureCertificate,
    pub(crate) open_observation: super::error::SqliteOpenObservation,
}

pub(super) use self::admission::{committed_page_sample, Sample};
#[cfg(test)]
pub(crate) fn install_schema_for_test(db: &Connection) -> Result<()> {
    store_root::install_schema(db)
}

#[cfg(test)]
use self::open::validate_existing_sqlite_schema_read_only;
use self::open::{read_store_manifest, validate_sqlite_schema_inventory, SQLITE_SCHEMA_DDL};
pub(super) use self::path::validate_sqlite_physical_open_preflight;
use self::path::{
    checked_header, require_sqlite_file_identity, sqlite_file_identity, validate_rollback_header,
    validate_sqlite_sidecar_absence, validate_store_format, FreshSqlitePlaceholder,
    SqliteFileIdentity,
};

struct ScopedJsonRead {
    documents: BTreeMap<(String, String), Value>,
    logical_bytes: usize,
}

fn decode_current_event(raw: &str, stage: &'static str) -> Result<MemoryStoreEvent> {
    let event: MemoryStoreEvent = bm_core::compact_runtime::json::from_str(raw)
        .map_err(|error| Error::config(stage, error.to_string()))?;
    event.validate_current_schema(stage)?;
    Ok(event)
}

fn row_get_usize(row: &rusqlite::Row<'_>, index: usize) -> rusqlite::Result<usize> {
    let raw: i64 = row.get(index)?;
    usize::try_from(raw).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(
            index,
            rusqlite::types::Type::Integer,
            Box::new(error),
        )
    })
}

struct SqliteImmutableReadSession<'a> {
    connection: atomic_turn_batch::ConnectionGuard<'a>,
    read: StoreReadSessionState,
}

impl Drop for SqliteImmutableReadSession<'_> {
    fn drop(&mut self) {
        let _ = self.connection.execute_batch("RELEASE bm_immutable_read");
    }
}

impl StoreImmutableReadSession for SqliteImmutableReadSession<'_> {
    fn json_keys_with_prefix(
        &mut self,
        namespace: &str,
        prefix: &str,
        after: &str,
        limit: usize,
    ) -> Result<Vec<String>> {
        json_prefix_keys(&self.connection, namespace, prefix, after, limit)
    }
    fn recent_catalog_heads(
        &mut self,
        space: &str,
        subject: &str,
        channel: &str,
        limit: usize,
    ) -> Result<Vec<bm_core::memory::ConversationCatalogHead>> {
        transcript_index::window(
            &self.connection,
            &super::transcript_query::CatalogSelection::recent(space, subject, channel),
            None,
            limit,
        )
    }
    fn read_json_known_keys(
        &mut self,
        addresses: &[(String, String)],
    ) -> Result<Vec<StoreBoundedKnownJsonRead>> {
        let mut reads = Vec::with_capacity(addresses.len());
        for (namespace, key) in addresses {
            let value = match cell::json(
                &self.connection,
                namespace,
                key,
                self.read.remaining_json_bytes(),
                "store_immutable_read_session",
            ) {
                Ok(value) => value,
                Err(e) => return self.read.fail(e),
            };
            reads.push(self.read.record_json(namespace, key, value)?);
        }
        Ok(reads)
    }

    fn read_blob_known_keys(
        &mut self,
        addresses: &[(String, String)],
    ) -> Result<Vec<StoreBoundedKnownBlobRead>> {
        let mut reads = Vec::with_capacity(addresses.len());
        for (namespace, key) in addresses {
            let value = match cell::blob(
                &self.connection,
                namespace,
                key,
                self.read.remaining_blob_bytes(),
                "store_immutable_read_session",
            ) {
                Ok(value) => value,
                Err(e) => return self.read.fail(e),
            };
            reads.push(self.read.record_blob(namespace, key, value)?);
        }
        Ok(reads)
    }

    fn receipt(&self) -> Result<StoreReadReceipt> {
        self.read.receipt()
    }

    fn begin_catalog_scan(&mut self) -> Result<()> {
        self.read.begin_catalog_scan()
    }

    fn checkpoint_catalog_batch(&mut self) -> Result<StoreReadReceipt> {
        self.read.checkpoint_catalog_batch()
    }
}

impl SqliteStoreEngine {
    #[cfg(feature = "nonproduction-replay-harness")]
    fn ensure_can_insert_event(
        capacity: StoreCapacityBudget,
        connection: &Connection,
        event: &MemoryStoreEvent,
    ) -> Result<()> {
        enforce_event_key_budget(capacity, event, "store_event_log")?;
        let duplicate: Option<String> = connection
            .query_row(
                "SELECT event_id FROM bm_event_log WHERE event_id = ?1",
                params![&event.event_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(|error| Error::storage("store_event_log", error))?;
        if duplicate.is_some() {
            return Err(Error::config("store_event_log", "duplicate event id"));
        }
        let count = store_root::usage(connection)?.event_count;
        if count >= capacity.event_log_max_items {
            return Err(store_budget_error(format!(
                "event log items {} exceed {}",
                count.saturating_add(1),
                capacity.event_log_max_items
            )));
        }
        Ok(())
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    fn ensure_json_entry_budget(
        capacity: StoreCapacityBudget,
        connection: &Connection,
        namespace: &str,
        key: &str,
    ) -> Result<()> {
        enforce_logical_key_budget(capacity, namespace, key, "sqlite_store_json_write")?;
        let exists: Option<i64> = connection
            .query_row(
                "SELECT 1 FROM bm_kv WHERE namespace = ?1 AND key = ?2",
                params![namespace, key],
                |row| row.get(0),
            )
            .optional()
            .map_err(|error| Error::storage("sqlite_store_json_write", error))?;
        if exists.is_some() {
            return Ok(());
        }
        let count = store_root::usage(connection)?.kv_entries;
        if count >= capacity.kv_max_entries {
            return Err(store_budget_error(format!(
                "kv entries {} exceed {}",
                count.saturating_add(1),
                capacity.kv_max_entries
            )));
        }
        Ok(())
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    fn ensure_blob_budget(
        capacity: StoreCapacityBudget,
        connection: &Connection,
        namespace: &str,
        key: &str,
        value_len: usize,
    ) -> Result<()> {
        enforce_logical_key_budget(capacity, namespace, key, "sqlite_store_blob_write")?;
        let previous: Option<usize> = connection
            .query_row(
                "SELECT length(value_blob) FROM bm_blob WHERE namespace = ?1 AND key = ?2",
                params![namespace, key],
                |row| row_get_usize(row, 0),
            )
            .optional()
            .map_err(|error| Error::storage("sqlite_store_blob_write", error))?;
        let current = store_root::usage(connection)?.blob_bytes;
        let next = current
            .saturating_sub(previous.unwrap_or(0))
            .saturating_add(value_len);
        if next > capacity.blob_max_bytes {
            return Err(store_budget_error(format!(
                "blob bytes {} exceed {}",
                next, capacity.blob_max_bytes
            )));
        }
        Ok(())
    }

    fn load_transaction_context(
        connection: &Connection,
        request: &StoreTransactionRequest,
        admission: &StoreTransactionAdmission,
    ) -> Result<StoreTransactionContext> {
        let capacity = admission.operation_capacity();
        let mut touched = BackendTransactionState::default();
        const STAGE: &str = "memory_write_transaction";
        let exhausted =
            || store_budget_error("transaction read set exceeds the pinned operation budget");
        let reads = request.read_set();
        let exact_addresses = reads.json.len().saturating_add(reads.blobs.len());
        if exact_addresses > capacity.kv_max_entries {
            return Err(exhausted());
        }
        let mut remaining_addresses = capacity.kv_max_entries - exact_addresses;
        let mut remaining_json = capacity.snapshot_max_bytes;
        for (namespace, key) in &reads.json {
            enforce_logical_key_budget(capacity, namespace, key, STAGE)?;
            if let Some((size, value)) =
                cell::json_with_size(connection, namespace, key, remaining_json, STAGE, exhausted)?
            {
                remaining_json -= size;
                touched.json.insert((namespace.clone(), key.clone()), value);
            }
        }
        // Start at the indexed BINARY lower bound and stop at the first key
        // outside the prefix. Only admitted keys are followed to their values.
        for (namespace, prefix) in &reads.json_prefixes {
            enforce_logical_key_budget(capacity, namespace, prefix, STAGE)?;
            let mut query = connection.prepare_cached(
                "SELECT substr(key,1,length(?2))=?2, CASE WHEN octet_length(key)<=?3 THEN key END FROM bm_kv
                 WHERE namespace=?1 AND key>=?2 ORDER BY key"
            ).map_err(|e|map_transaction_error(STAGE,e))?;
            let mut rows = query
                .query(params![
                    namespace,
                    prefix,
                    capacity.logical_key_max_bytes as i64
                ])
                .map_err(|e| map_transaction_error(STAGE, e))?;
            while let Some(row) = rows.next().map_err(|e| map_transaction_error(STAGE, e))? {
                if !row
                    .get::<_, bool>(0)
                    .map_err(|e| map_transaction_error(STAGE, e))?
                {
                    break;
                }
                let text = row
                    .get_ref(1)
                    .map_err(|e| map_transaction_error(STAGE, e))?
                    .as_str_or_null()
                    .map_err(|e| Error::storage(STAGE, e))?
                    .ok_or_else(exhausted)?;
                let address = (namespace.clone(), text.to_owned());
                if touched.json.contains_key(&address) {
                    continue;
                }
                remaining_addresses = remaining_addresses.checked_sub(1).ok_or_else(exhausted)?;
                let (size, value) = cell::json_with_size(
                    connection,
                    namespace,
                    text,
                    remaining_json,
                    STAGE,
                    exhausted,
                )?
                .ok_or_else(|| Error::config_code(STAGE, "pinned_address_missing"))?;
                remaining_json -= size;
                touched.json.insert(address, value);
            }
        }
        super::transaction::expand_owner_transaction_dependencies(
            request,
            capacity,
            &mut touched,
            |ns, prefix, after, count| json_prefix_keys(connection, ns, prefix, after, count),
            |namespace, key, remaining| {
                Ok(
                    cell::json_with_size(connection, namespace, key, remaining, STAGE, exhausted)?
                        .map(|(_, value)| value),
                )
            },
        )?;
        if touched.json.len().saturating_add(reads.blobs.len()) > capacity.kv_max_entries {
            return Err(exhausted());
        }
        let mut remaining_blob = capacity.blob_max_bytes;
        for (namespace, key) in &reads.blobs {
            enforce_logical_key_budget(capacity, namespace, key, STAGE)?;
            if let Some(value) =
                cell::blob_with_limit(connection, namespace, key, remaining_blob, STAGE, exhausted)?
            {
                remaining_blob -= value.len();
                touched
                    .blobs
                    .insert((namespace.clone(), key.clone()), value);
            }
        }
        let event_ids = request
            .mutations
            .iter()
            .filter_map(crate::store_internal::transaction::mutation_event_id)
            .collect_btree_set();
        let mut existing_event_ids = BTreeSet::new();
        let mut read_id = connection
            .prepare_cached("SELECT event_id FROM bm_event_log WHERE event_id = ?1")
            .map_err(|e| map_transaction_error("memory_write_transaction", e))?;
        for event_id in event_ids {
            let exists: Option<String> = read_id
                .query_row([event_id], |row| row.get(0))
                .optional()
                .map_err(|e| map_transaction_error("memory_write_transaction", e))?;
            existing_event_ids.extend(exists);
        }
        if request.initializes_authority_directory() {
            let mut statement = connection
                .prepare("SELECT event_json FROM bm_event_log")
                .map_err(|e| Error::storage(STAGE, e))?;
            let rows = statement
                .query_map([], |row| row.get::<_, String>(0))
                .map_err(|e| Error::storage(STAGE, e))?;
            for row in rows {
                let event =
                    decode_current_event(&row.map_err(|e| Error::storage(STAGE, e))?, STAGE)?;
                super::platform::subject_authority::require_bootstrap_event(&event)?;
            }
        }
        let usage =
            if admission.has_sqlite_growth_sample() && !request.initializes_authority_directory() {
                StoreBackendUsage::touched(&touched)
            } else {
                // A bare replay engine has only its caller-supplied capacity.
                store_root::usage(connection)?
            };
        Ok(StoreTransactionContext {
            touched,
            usage,
            existing_event_ids,
        })
    }
}

impl SqliteStoreEngine {
    fn apply_admitted_write(
        tx: &Connection,
        request: &StoreTransactionRequest,
        admission: &StoreTransactionAdmission,
    ) -> Result<StoreTransactionReport> {
        super::platform::subject_authority::validate_live_authority(admission, |ns, key| {
            cell::json(
                tx,
                ns,
                key,
                admission.operation_capacity().snapshot_max_bytes,
                "memory_write_transaction",
            )
        })?;
        let context = Self::load_transaction_context(tx, request, admission)?;
        let plan = apply_transaction(admission, request, &context)?;

        if !plan.effective_mutations.is_empty() {
            if archive_publication::observational_append(tx, &plan.effective_mutations)? {
                store_root::advance_observation(tx)?;
            } else {
                store_root::advance(tx)?;
            }
        }
        let execute = |sql: &'static str, bindings: &[&dyn rusqlite::ToSql]| -> Result<usize> {
            tx.prepare_cached(sql)
                .and_then(|mut statement| statement.execute(bindings))
                .map_err(|error| map_transaction_error("memory_write_transaction", error))
        };
        for mutation in &plan.effective_mutations {
            match mutation {
                StoreEngineMutation::PutJson {
                    namespace,
                    key,
                    value,
                } => {
                    let raw =
                        bm_core::compact_runtime::json::to_string(value).map_err(|error| {
                            Error::config("memory_write_transaction", error.to_string())
                        })?;
                    execute(archive_publication::PUT_JSON, params![namespace, key, raw])?;
                }
                StoreEngineMutation::DeleteJson { namespace, key } => {
                    execute(
                        "DELETE FROM bm_kv WHERE namespace = ?1 AND key = ?2",
                        params![namespace, key],
                    )?;
                }
                StoreEngineMutation::PutBlob {
                    namespace,
                    key,
                    value,
                } => {
                    execute(
                        archive_publication::PUT_BLOB,
                        params![namespace, key, value],
                    )?;
                }
                StoreEngineMutation::DeleteBlob { namespace, key } => {
                    execute(
                        "DELETE FROM bm_blob WHERE namespace = ?1 AND key = ?2",
                        params![namespace, key],
                    )?;
                }
                StoreEngineMutation::AppendEvent { event } => {
                    let raw = serialize_event(event)?;
                    execute(
                        "INSERT INTO bm_event_log(event_id,event_json,protected) VALUES (?1,?2,?3)",
                        params![
                            &event.event_id,
                            raw,
                            crate::store_internal::engine::event_is_protected_owner(event)
                        ],
                    )?;
                }
                StoreEngineMutation::DeleteJsonIfPresent { .. }
                | StoreEngineMutation::DeleteBlobIfPresent { .. } => {
                    return Err(Error::config(
                        "memory_write_transaction",
                        "conditional mutation reached SQLite primitive execution",
                    ));
                }
            }
        }
        Ok(plan.report)
    }
}

impl StoreEventLog for SqliteStoreEngine {
    #[cfg(feature = "nonproduction-replay-harness")]
    fn append_event(&self, event: MemoryStoreEvent) -> Result<()> {
        let raw = bm_core::compact_runtime::json::to_string(&event)
            .map_err(|error| Error::config("store_event_log", error.to_string()))?;
        let connection = self
            .connection
            .lock()
            .map_err(|error| Error::config("store_event_log", error.to_string()))?;
        Self::ensure_can_insert_event(self.capacity, &connection, &event)?;
        connection
            .execute(
                "INSERT INTO bm_event_log(event_id,event_json,protected) VALUES (?1,?2,?3)",
                params![
                    event.event_id,
                    raw,
                    crate::store_internal::engine::event_is_protected_owner(&event)
                ],
            )
            .map_err(|error| {
                if error.to_string().contains("UNIQUE") {
                    Error::config("store_event_log", "duplicate event id")
                } else {
                    Error::storage("store_event_log", error)
                }
            })?;
        Ok(())
    }

    #[cfg(any(test, feature = "nonproduction-replay-harness"))]
    fn read_events(&self) -> Result<Vec<MemoryStoreEvent>> {
        let connection = self
            .connection
            .lock()
            .map_err(|error| Error::config("store_event_log", error.to_string()))?;
        let count = store_root::usage(&connection)?.event_count;
        if count > self.capacity.event_log_max_items {
            return Err(store_budget_error(format!(
                "event log items {} exceed {}",
                count, self.capacity.event_log_max_items
            )));
        }
        let mut statement = connection
            .prepare("SELECT event_json FROM bm_event_log ORDER BY sequence ASC")
            .map_err(|error| Error::storage("store_event_log", error))?;
        let rows = statement
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|error| Error::storage("store_event_log", error))?;
        let mut events = Vec::new();
        for row in rows {
            let raw = row.map_err(|error| Error::storage("store_event_log", error))?;
            events.push(decode_current_event(&raw, "store_event_log")?);
        }
        Ok(events)
    }
}

impl StoreEngine for SqliteStoreEngine {
    fn sqlite_archive_source(&self) -> Option<&Self> {
        Some(self)
    }

    fn with_atomic_write(
        &self,
        run: &mut dyn FnMut(std::sync::Arc<dyn StoreEngine>) -> Result<()>,
    ) -> Result<()> {
        self.run_atomic_turn_batch(run)
    }

    fn admission_authority(&self) -> &StoreAdmissionAuthority {
        &self.admission_authority
    }

    fn read_metric_events(
        &self,
        capacity: StoreCapacityBudget,
    ) -> Result<StoreMetricEventSourceRead> {
        let mut connection = self
            .connection
            .lock()
            .map_err(|error| Error::config("runtime_metrics_event_store", error.to_string()))?;
        let read = connection
            .savepoint()
            .map_err(|error| Error::storage("runtime_metrics_event_store", error))?;
        metrics::read_events(&read, capacity)
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    fn store_capacity(&self) -> StoreCapacityBudget {
        self.capacity
    }

    fn commit_transaction_admitted(
        &self,
        request: &StoreTransactionRequest,
        admission: &StoreTransactionAdmission,
    ) -> Result<StoreTransactionReport> {
        let connection = self
            .connection
            .lock()
            .map_err(|error| Error::config("memory_write_transaction", error.to_string()))?;
        if let Some(batch) = &self.connection.batch {
            return batch.apply(&connection, self, request, admission);
        }
        let mut tx = disk_capacity::WriteFence::new(&connection)?
            .begin(|error| map_transaction_error("memory_write_transaction", error))?;
        #[cfg(feature = "nonproduction-replay-harness")]
        replay_harness_pause_after_begin_immediate()?;
        admission.validate_inside_engine_fence(self.capacity, &self.admission_authority)?;
        tx.reserve(|bytes, unit| admission.sqlite_growth_budget(bytes, unit))?;
        let mut report = Self::apply_admitted_write(&tx, request, admission)?;
        report.budget_report.sqlite =
            tx.commit(|error| map_transaction_error("memory_write_transaction", error))?;
        Ok(report)
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    fn read_consistent(
        &self,
        request: &StoreConsistentReadRequest,
    ) -> Result<StoreConsistentReadResult> {
        let mut connection = self
            .connection
            .lock()
            .map_err(|error| Error::config("store_consistent_read", error.to_string()))?;
        let tx = connection
            .savepoint()
            .map_err(|error| map_transaction_error("store_consistent_read", error))?;
        let mut state = BackendTransactionState::default();
        for address in &request.json {
            let raw: Option<String> = tx
                .query_row(
                    "SELECT value_json FROM bm_kv WHERE namespace = ?1 AND key = ?2",
                    params![&address.namespace, &address.key],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|error| map_transaction_error("store_consistent_read", error))?;
            if let Some(raw) = raw {
                let value = bm_core::compact_runtime::json::from_str(&raw)
                    .map_err(|error| Error::config("store_consistent_read", error.to_string()))?;
                state
                    .json
                    .insert((address.namespace.clone(), address.key.clone()), value);
            }
        }
        for address in &request.blobs {
            let value: Option<Vec<u8>> = tx
                .query_row(
                    "SELECT value_blob FROM bm_blob WHERE namespace = ?1 AND key = ?2",
                    params![&address.namespace, &address.key],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|error| map_transaction_error("store_consistent_read", error))?;
            if let Some(value) = value {
                state
                    .blobs
                    .insert((address.namespace.clone(), address.key.clone()), value);
            }
        }
        if request.include_events {
            let mut statement = tx
                .prepare("SELECT event_json FROM bm_event_log ORDER BY sequence ASC")
                .map_err(|error| map_transaction_error("store_consistent_read", error))?;
            let rows = statement
                .query_map([], |row| row.get::<_, String>(0))
                .map_err(|error| map_transaction_error("store_consistent_read", error))?;
            for row in rows {
                let raw =
                    row.map_err(|error| map_transaction_error("store_consistent_read", error))?;
                state
                    .events
                    .push(decode_current_event(&raw, "store_consistent_read")?);
            }
        }
        let result = read_consistent_from_state(request, &state);
        tx.commit()
            .map_err(|error| map_transaction_error("store_consistent_read", error))?;
        Ok(result)
    }

    fn read_consistent_known_keys(
        &self,
        json_keys: &[(String, String)],
        blob_keys: &[(String, String)],
        include_events: bool,
        capacity: StoreCapacityBudget,
    ) -> Result<StoreBoundedKnownKeyReadResult> {
        let requested_entries = json_keys.len().saturating_add(blob_keys.len());
        if requested_entries > capacity.kv_max_entries {
            return Err(Error::config(
                "store_consistent_read_budget_exceeded",
                format!(
                    "requested entries {requested_entries} exceed {}",
                    capacity.kv_max_entries
                ),
            ));
        }
        let mut addresses = BTreeSet::new();
        for (kind, keys) in [("json", json_keys), ("blob", blob_keys)] {
            for (namespace, key) in keys {
                enforce_logical_key_budget(capacity, namespace, key, "store_consistent_read")?;
                if !addresses.insert((kind, namespace.as_str(), key.as_str())) {
                    return Err(Error::config(
                        "store_consistent_read",
                        format!("duplicate {kind} known-key address {namespace}/{key}"),
                    ));
                }
            }
        }

        let mut connection = self
            .connection
            .lock()
            .map_err(|error| Error::config("store_consistent_read", error.to_string()))?;
        let tx = connection
            .savepoint()
            .map_err(|error| map_transaction_error("store_consistent_read", error))?;
        let mut json = std::collections::BTreeMap::new();
        let mut json_bytes = 0_usize;
        for (namespace, key) in json_keys {
            let bytes: Option<usize> = tx
                .query_row(
                    "SELECT length(value_json) FROM bm_kv WHERE namespace = ?1 AND key = ?2",
                    params![namespace, key],
                    |row| row_get_usize(row, 0),
                )
                .optional()
                .map_err(|error| map_transaction_error("store_consistent_read", error))?;
            if let Some(bytes) = bytes {
                json_bytes = json_bytes.checked_add(bytes).ok_or_else(|| {
                    store_budget_error("consistent known-key JSON byte count overflow")
                })?;
                if json_bytes > capacity.snapshot_max_bytes {
                    return Err(Error::config(
                        "store_consistent_read_budget_exceeded",
                        format!(
                            "JSON bytes {json_bytes} exceed {}",
                            capacity.snapshot_max_bytes
                        ),
                    ));
                }
                let raw: String = tx
                    .query_row(
                        "SELECT value_json FROM bm_kv WHERE namespace = ?1 AND key = ?2",
                        params![namespace, key],
                        |row| row.get(0),
                    )
                    .map_err(|error| map_transaction_error("store_consistent_read", error))?;
                let value = bm_core::compact_runtime::json::from_str(&raw)
                    .map_err(|error| Error::config("store_consistent_read", error.to_string()))?;
                json.insert((namespace.clone(), key.clone()), value);
            }
        }
        let mut blobs = std::collections::BTreeMap::new();
        let mut blob_bytes = 0_usize;
        for (namespace, key) in blob_keys {
            let bytes: Option<usize> = tx
                .query_row(
                    "SELECT length(value_blob) FROM bm_blob WHERE namespace = ?1 AND key = ?2",
                    params![namespace, key],
                    |row| row_get_usize(row, 0),
                )
                .optional()
                .map_err(|error| map_transaction_error("store_consistent_read", error))?;
            if let Some(bytes) = bytes {
                blob_bytes = blob_bytes.checked_add(bytes).ok_or_else(|| {
                    store_budget_error("consistent known-key blob byte count overflow")
                })?;
                if blob_bytes > capacity.blob_max_bytes {
                    return Err(Error::config(
                        "store_consistent_read_budget_exceeded",
                        format!("blob bytes {blob_bytes} exceed {}", capacity.blob_max_bytes),
                    ));
                }
                let value: Vec<u8> = tx
                    .query_row(
                        "SELECT value_blob FROM bm_blob WHERE namespace = ?1 AND key = ?2",
                        params![namespace, key],
                        |row| row.get(0),
                    )
                    .map_err(|error| map_transaction_error("store_consistent_read", error))?;
                blobs.insert((namespace.clone(), key.clone()), value);
            }
        }
        let events = if include_events {
            let (event_count, event_bytes): (usize, usize) = tx
                .query_row(
                    "SELECT COUNT(*), COALESCE(SUM(octet_length(event_json)), 0) FROM bm_event_log",
                    [],
                    |row| Ok((row_get_usize(row, 0)?, row_get_usize(row, 1)?)),
                )
                .map_err(|error| map_transaction_error("store_consistent_read", error))?;
            if event_count > capacity.event_log_max_items
                || json_bytes.saturating_add(event_bytes) > capacity.snapshot_max_bytes
            {
                return Err(Error::config(
                    "store_consistent_read_budget_exceeded",
                    "event log exceeds the consistent known-key read budget",
                ));
            }
            let mut statement = tx
                .prepare("SELECT event_json FROM bm_event_log ORDER BY sequence ASC")
                .map_err(|error| map_transaction_error("store_consistent_read", error))?;
            let rows = statement
                .query_map([], |row| row.get::<_, String>(0))
                .map_err(|error| map_transaction_error("store_consistent_read", error))?;
            let mut events = Vec::with_capacity(event_count);
            for row in rows {
                let raw =
                    row.map_err(|error| map_transaction_error("store_consistent_read", error))?;
                events.push(decode_current_event(&raw, "store_consistent_read")?);
            }
            events
        } else {
            Vec::new()
        };
        let result = read_bounded_known_keys_from_parts(
            json_keys,
            blob_keys,
            include_events,
            capacity,
            &json,
            &blobs,
            &events,
        )?;
        tx.commit()
            .map_err(|error| map_transaction_error("store_consistent_read", error))?;
        Ok(result)
    }

    fn open_immutable_read_session<'a>(
        &'a self,
        capacity: StoreCapacityBudget,
    ) -> Result<Box<dyn StoreImmutableReadSession + 'a>> {
        validate_immutable_read_session_capacity(self.capacity, capacity)?;
        let connection = self
            .connection
            .lock()
            .map_err(|error| Error::config("store_immutable_read_session", error.to_string()))?;
        connection
            .execute_batch("SAVEPOINT bm_immutable_read")
            .map_err(|error| map_transaction_error("store_immutable_read_session", error))?;
        let pinned_schema_version = connection
            .query_row(
                "SELECT schema_version FROM bm_schema WHERE schema_id = ?1",
                params![STORE_SCHEMA_ID],
                |row| row.get::<_, u32>(0),
            )
            .optional()
            .map_err(|error| map_transaction_error("store_immutable_read_session", error));
        match pinned_schema_version {
            Ok(Some(schema_version)) if schema_version == STORE_SCHEMA_VERSION => {}
            Ok(Some(schema_version)) => {
                let _ = connection.execute_batch("RELEASE bm_immutable_read");
                return Err(Error::config(
                    "store_immutable_read_session",
                    format!(
                        "pinned schema version {schema_version} differs from {STORE_SCHEMA_VERSION}"
                    ),
                ));
            }
            Ok(None) => {
                let _ = connection.execute_batch("RELEASE bm_immutable_read");
                return Err(Error::config(
                    "store_immutable_read_session",
                    "pinned schema manifest row is missing",
                ));
            }
            Err(error) => {
                let _ = connection.execute_batch("RELEASE bm_immutable_read");
                return Err(error);
            }
        }
        Ok(Box::new(SqliteImmutableReadSession {
            connection,
            read: StoreReadSessionState::new(capacity),
        }))
    }

    fn read_scoped_projection(
        &self,
        request: &crate::StoreScopedProjectionRequest,
        capacity: StoreCapacityBudget,
    ) -> Result<crate::StoreScopedProjection> {
        self.read_scoped_projection_internal(request, capacity, false, false)
            .map(|result| result.projection)
    }

    fn read_scoped_projection_with_visual_media(
        &self,
        request: &crate::StoreScopedProjectionRequest,
        capacity: StoreCapacityBudget,
    ) -> Result<super::engine::StoreScopedVisualMediaProjection> {
        self.read_scoped_projection_internal(request, capacity, true, false)
    }

    fn read_scoped_projection_with_transcript_blobs(
        &self,
        request: &crate::StoreScopedProjectionRequest,
        capacity: StoreCapacityBudget,
        include_visual_media: bool,
    ) -> Result<super::engine::StoreScopedVisualMediaProjection> {
        self.read_scoped_projection_internal(request, capacity, include_visual_media, true)
    }

    fn replace_scoped_projection(
        &self,
        request: &crate::StoreScopedProjectionReplaceRequest,
        admission: &StoreTransactionAdmission,
    ) -> Result<crate::StoreScopedProjectionReplaceReport> {
        self.replace_scoped_projection_internal(request, None, admission)
    }

    fn replace_scoped_projection_with_visual_media(
        &self,
        request: &crate::StoreScopedProjectionReplaceRequest,
        media_blobs: &[StoreSnapshotBlob],
        admission: &StoreTransactionAdmission,
    ) -> Result<crate::StoreScopedProjectionReplaceReport> {
        self.replace_scoped_projection_internal(request, Some(media_blobs), admission)
    }

    fn get_json_value(&self, namespace: &str, key: &str) -> Result<Option<Value>> {
        enforce_logical_key_budget(self.capacity, namespace, key, "sqlite_store_json_read")?;
        let connection = self
            .connection
            .lock()
            .map_err(|error| Error::config("sqlite_store_json_read", error.to_string()))?;
        cell::json(
            &connection,
            namespace,
            key,
            self.capacity.snapshot_max_bytes,
            "sqlite_store_json_read",
        )
    }

    fn read_json_for_decode(
        &self,
        _seal: crate::store_internal::engine::StoreDecodeSeal,
        namespace: &str,
        key: &str,
        on_bytes: &mut dyn FnMut(&[u8]) -> Result<()>,
        _on_value: &mut dyn FnMut(&Value) -> Result<()>,
    ) -> Result<bool> {
        enforce_logical_key_budget(self.capacity, namespace, key, "sqlite_store_json_read")?;
        let raw = {
            let connection = self
                .connection
                .lock()
                .map_err(|error| Error::config("sqlite_store_json_read", error.to_string()))?;
            cell::json_raw(
                &connection,
                namespace,
                key,
                self.capacity.snapshot_max_bytes,
                "sqlite_store_json_read",
            )?
        };
        match raw {
            Some(text) => {
                on_bytes(text.as_bytes())?;
                Ok(true)
            }
            None => Ok(false),
        }
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    fn put_json_value(&self, namespace: &str, key: &str, value: Value) -> Result<()> {
        let raw = bm_core::compact_runtime::json::to_string(&value)
            .map_err(|error| Error::config("sqlite_store_json_write", error.to_string()))?;
        let connection = self
            .connection
            .lock()
            .map_err(|error| Error::config("sqlite_store_json_write", error.to_string()))?;
        Self::ensure_json_entry_budget(self.capacity, &connection, namespace, key)?;
        connection
            .execute(archive_publication::PUT_JSON, params![namespace, key, raw])
            .map_err(|error| Error::storage("sqlite_store_json_write", error))?;
        Ok(())
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    fn delete_json_value(&self, namespace: &str, key: &str) -> Result<bool> {
        enforce_logical_key_budget(self.capacity, namespace, key, "sqlite_store_json_delete")?;
        let connection = self
            .connection
            .lock()
            .map_err(|error| Error::config("sqlite_store_json_delete", error.to_string()))?;
        let existed: bool = connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM bm_kv WHERE namespace = ?1 AND key = ?2)",
                params![namespace, key],
                |row| row.get(0),
            )
            .map_err(|error| Error::storage("sqlite_store_json_delete", error))?;
        connection
            .execute(
                "DELETE FROM bm_kv WHERE namespace = ?1 AND key = ?2",
                params![namespace, key],
            )
            .map_err(|error| Error::storage("sqlite_store_json_delete", error))?;
        Ok(existed)
    }

    fn message_index_window(
        &self,
        query: &super::message_index::MessageSelection<'_>,
        after: Option<&super::message_index::MessageIndexPosition>,
        limit: usize,
    ) -> Result<Vec<(String, super::message_index::MessageIndexCandidate)>> {
        let db = self
            .connection
            .lock()
            .map_err(|e| Error::config(super::message_index::STAGE, e.to_string()))?;
        message_index::window(&db, query, after, limit)
    }

    fn catalog_window(
        &self,
        selection: &super::transcript_query::CatalogSelection<'_>,
        after: Option<(u64, &str, &str)>,
        limit: usize,
    ) -> Result<Vec<bm_core::memory::ConversationCatalogHead>> {
        let db = self.connection.lock().map_err(|error| {
            Error::config("conversation_transcript_catalog_index", error.to_string())
        })?;
        transcript_index::window(&db, selection, after, limit)
    }

    fn list_json_keys(&self, namespace: &str) -> Result<Vec<String>> {
        enforce_logical_key_budget(self.capacity, namespace, "", "sqlite_store_json_list")?;
        let connection = self
            .connection
            .lock()
            .map_err(|error| Error::config("sqlite_store_json_list", error.to_string()))?;
        let mut statement = connection
            .prepare("SELECT key FROM bm_kv WHERE namespace = ?1 ORDER BY key ASC")
            .map_err(|error| Error::storage("sqlite_store_json_list", error))?;
        let rows = statement
            .query_map(params![namespace], |row| row.get::<_, String>(0))
            .map_err(|error| Error::storage("sqlite_store_json_list", error))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|error| Error::storage("sqlite_store_json_list", error))?);
        }
        Ok(out)
    }

    fn list_json_keys_by_prefix_window(
        &self,
        namespace: &str,
        prefix: &str,
        after_key: Option<&str>,
        limit: usize,
    ) -> Result<Vec<String>> {
        enforce_logical_key_budget(self.capacity, namespace, prefix, "sqlite_store_json_list")?;
        if limit == 0 {
            return Ok(Vec::new());
        }
        let connection = self
            .connection
            .lock()
            .map_err(|error| Error::config("sqlite_store_json_list", error.to_string()))?;
        let limit_i64 = i64::try_from(limit).unwrap_or(i64::MAX);
        let upper = super::engine::prefix_exclusive_upper_bound(prefix);
        let mut out = Vec::new();
        match (after_key, upper.as_deref()) {
            (Some(after), Some(bound)) if after >= prefix => {
                let mut stmt = connection
                    .prepare_cached(
                        "SELECT key FROM bm_kv WHERE namespace = ?1 AND key > ?2 AND key < ?3 ORDER BY key ASC LIMIT ?4",
                    )
                    .map_err(|error| Error::storage("sqlite_store_json_list", error))?;
                let rows = stmt
                    .query_map(params![namespace, after, bound, limit_i64], |row| {
                        row.get::<_, String>(0)
                    })
                    .map_err(|error| Error::storage("sqlite_store_json_list", error))?;
                for row in rows {
                    let key =
                        row.map_err(|error| Error::storage("sqlite_store_json_list", error))?;
                    if !key.starts_with(prefix) {
                        break;
                    }
                    out.push(key);
                }
            }
            (_, Some(bound)) => {
                let mut stmt = connection
                    .prepare_cached(
                        "SELECT key FROM bm_kv WHERE namespace = ?1 AND key >= ?2 AND key < ?3 ORDER BY key ASC LIMIT ?4",
                    )
                    .map_err(|error| Error::storage("sqlite_store_json_list", error))?;
                let rows = stmt
                    .query_map(params![namespace, prefix, bound, limit_i64], |row| {
                        row.get::<_, String>(0)
                    })
                    .map_err(|error| Error::storage("sqlite_store_json_list", error))?;
                for row in rows {
                    let key =
                        row.map_err(|error| Error::storage("sqlite_store_json_list", error))?;
                    if !key.starts_with(prefix) {
                        break;
                    }
                    out.push(key);
                }
            }
            (Some(after), None) => {
                let start = after.max(prefix);
                let mut stmt = connection
                    .prepare_cached(
                        "SELECT key FROM bm_kv WHERE namespace = ?1 AND key > ?2 ORDER BY key ASC LIMIT ?3",
                    )
                    .map_err(|error| Error::storage("sqlite_store_json_list", error))?;
                let rows = stmt
                    .query_map(params![namespace, start, limit_i64], |row| {
                        row.get::<_, String>(0)
                    })
                    .map_err(|error| Error::storage("sqlite_store_json_list", error))?;
                for row in rows {
                    let key =
                        row.map_err(|error| Error::storage("sqlite_store_json_list", error))?;
                    if !key.starts_with(prefix) {
                        break;
                    }
                    out.push(key);
                }
            }
            (None, None) => {
                let mut stmt = connection
                    .prepare_cached(
                        "SELECT key FROM bm_kv WHERE namespace = ?1 AND key >= ?2 ORDER BY key ASC LIMIT ?3",
                    )
                    .map_err(|error| Error::storage("sqlite_store_json_list", error))?;
                let rows = stmt
                    .query_map(params![namespace, prefix, limit_i64], |row| {
                        row.get::<_, String>(0)
                    })
                    .map_err(|error| Error::storage("sqlite_store_json_list", error))?;
                for row in rows {
                    let key =
                        row.map_err(|error| Error::storage("sqlite_store_json_list", error))?;
                    if !key.starts_with(prefix) {
                        break;
                    }
                    out.push(key);
                }
            }
        }
        Ok(out)
    }

    fn get_blob(&self, namespace: &str, key: &str) -> Result<Option<Vec<u8>>> {
        enforce_logical_key_budget(self.capacity, namespace, key, "sqlite_store_blob_read")?;
        let connection = self
            .connection
            .lock()
            .map_err(|error| Error::config("sqlite_store_blob_read", error.to_string()))?;
        cell::blob(
            &connection,
            namespace,
            key,
            self.capacity.blob_max_bytes,
            "sqlite_store_blob_read",
        )
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    fn put_blob(&self, namespace: &str, key: &str, value: &[u8]) -> Result<()> {
        let connection = self
            .connection
            .lock()
            .map_err(|error| Error::config("sqlite_store_blob_write", error.to_string()))?;
        Self::ensure_blob_budget(self.capacity, &connection, namespace, key, value.len())?;
        connection
            .execute(
                archive_publication::PUT_BLOB,
                params![namespace, key, value],
            )
            .map_err(|error| Error::storage("sqlite_store_blob_write", error))?;
        Ok(())
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    fn delete_blob(&self, namespace: &str, key: &str) -> Result<bool> {
        enforce_logical_key_budget(self.capacity, namespace, key, "sqlite_store_blob_delete")?;
        let connection = self
            .connection
            .lock()
            .map_err(|error| Error::config("sqlite_store_blob_delete", error.to_string()))?;
        let rows = connection
            .execute(
                "DELETE FROM bm_blob WHERE namespace = ?1 AND key = ?2",
                params![namespace, key],
            )
            .map_err(|error| Error::storage("sqlite_store_blob_delete", error))?;
        Ok(rows > 0)
    }

    fn list_blob_keys(&self, namespace: &str) -> Result<Vec<String>> {
        enforce_logical_key_budget(self.capacity, namespace, "", "sqlite_store_blob_list")?;
        let connection = self
            .connection
            .lock()
            .map_err(|error| Error::config("sqlite_store_blob_list", error.to_string()))?;
        let mut statement = connection
            .prepare("SELECT key FROM bm_blob WHERE namespace = ?1 ORDER BY key ASC")
            .map_err(|error| Error::storage("sqlite_store_blob_list", error))?;
        let rows = statement
            .query_map(params![namespace], |row| row.get::<_, String>(0))
            .map_err(|error| Error::storage("sqlite_store_blob_list", error))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|error| Error::storage("sqlite_store_blob_list", error))?);
        }
        Ok(out)
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    fn replace_snapshot(
        &self,
        json_namespaces: &[&str],
        blob_namespaces: &[&str],
        json_docs: &[StoreSnapshotJsonDoc],
        blobs: &[StoreSnapshotBlob],
        events: &[MemoryStoreEvent],
    ) -> Result<StoreSnapshotReplaceReport> {
        super::platform::subject_authority::reject_replacement(
            json_namespaces.iter().copied(),
            json_docs,
        )?;
        if events.len() > self.capacity.event_log_max_items {
            return Err(store_budget_error(format!(
                "event log items {} exceed {}",
                events.len(),
                self.capacity.event_log_max_items
            )));
        }
        let mut event_ids = std::collections::BTreeSet::new();
        let mut encoded_events = Vec::with_capacity(events.len());
        for event in events {
            enforce_event_key_budget(self.capacity, event, "sqlite_store_snapshot_import")?;
            if !event_ids.insert(event.event_id.clone()) {
                return Err(Error::config(
                    "store_event_log",
                    format!("duplicate event id {}", event.event_id),
                ));
            }
            encoded_events.push((event.event_id.clone(), serialize_event(event)?));
        }
        let encoded_docs = json_docs
            .iter()
            .map(|doc| {
                enforce_logical_key_budget(
                    self.capacity,
                    &doc.namespace,
                    &doc.key,
                    "sqlite_store_snapshot_import",
                )?;
                bm_core::compact_runtime::json::to_string(&doc.value)
                    .map(|raw| (doc.namespace.clone(), doc.key.clone(), raw))
                    .map_err(|error| {
                        Error::config("sqlite_store_snapshot_import", error.to_string())
                    })
            })
            .collect::<Result<Vec<_>>>()?;

        let json_snapshot_keys = json_docs
            .iter()
            .map(|doc| (doc.namespace.clone(), doc.key.clone()))
            .collect_btree_set();
        let blob_snapshot_keys = blobs
            .iter()
            .map(|blob| {
                enforce_logical_key_budget(
                    self.capacity,
                    &blob.namespace,
                    &blob.key,
                    "sqlite_store_snapshot_import",
                )?;
                Ok((blob.namespace.clone(), blob.key.clone()))
            })
            .try_collect_btree_set()?;

        let mut connection = self
            .connection
            .lock()
            .map_err(|error| Error::config("sqlite_store_snapshot_import", error.to_string()))?;
        let tx = connection
            .transaction()
            .map_err(|error| Error::storage("sqlite_store_snapshot_import", error))?;
        let retained_json_entries = count_retained_rows(
            &tx,
            "bm_kv",
            "sqlite_store_snapshot_import",
            json_namespaces,
        )?;
        let final_json_entries = retained_json_entries.saturating_add(json_docs.len());
        if final_json_entries > self.capacity.kv_max_entries {
            return Err(store_budget_error(format!(
                "kv entries {} exceed {}",
                final_json_entries, self.capacity.kv_max_entries
            )));
        }
        let retained_blob_lengths =
            retained_blob_lengths(&tx, "sqlite_store_snapshot_import", blob_namespaces)?;
        validate_restore_post_image_blob_bytes(
            self.capacity,
            retained_blob_lengths,
            blobs.iter().map(|blob| blob.value.len()),
        )?;

        let mut json_deleted = 0usize;
        for namespace in json_namespaces {
            let mut statement = tx
                .prepare("SELECT key FROM bm_kv WHERE namespace = ?1 ORDER BY key ASC")
                .map_err(|error| Error::storage("sqlite_store_snapshot_import", error))?;
            let rows = statement
                .query_map(params![namespace], |row| row.get::<_, String>(0))
                .map_err(|error| Error::storage("sqlite_store_snapshot_import", error))?;
            for row in rows {
                let key =
                    row.map_err(|error| Error::storage("sqlite_store_snapshot_import", error))?;
                if !json_snapshot_keys.contains(&((*namespace).to_string(), key)) {
                    json_deleted = json_deleted.saturating_add(1);
                }
            }
            drop(statement);
            tx.execute("DELETE FROM bm_kv WHERE namespace = ?1", params![namespace])
                .map_err(|error| Error::storage("sqlite_store_snapshot_import", error))?;
        }
        for (namespace, key, raw) in encoded_docs {
            tx.execute(archive_publication::PUT_JSON, params![namespace, key, raw])
                .map_err(|error| Error::storage("sqlite_store_snapshot_import", error))?;
        }

        let mut blobs_deleted = 0usize;
        for namespace in blob_namespaces {
            let mut statement = tx
                .prepare("SELECT key FROM bm_blob WHERE namespace = ?1 ORDER BY key ASC")
                .map_err(|error| Error::storage("sqlite_store_snapshot_import", error))?;
            let rows = statement
                .query_map(params![namespace], |row| row.get::<_, String>(0))
                .map_err(|error| Error::storage("sqlite_store_snapshot_import", error))?;
            for row in rows {
                let key =
                    row.map_err(|error| Error::storage("sqlite_store_snapshot_import", error))?;
                if !blob_snapshot_keys.contains(&((*namespace).to_string(), key)) {
                    blobs_deleted = blobs_deleted.saturating_add(1);
                }
            }
            drop(statement);
            tx.execute(
                "DELETE FROM bm_blob WHERE namespace = ?1",
                params![namespace],
            )
            .map_err(|error| Error::storage("sqlite_store_snapshot_import", error))?;
        }
        for blob in blobs {
            tx.execute(
                archive_publication::PUT_BLOB,
                params![&blob.namespace, &blob.key, &blob.value],
            )
            .map_err(|error| Error::storage("sqlite_store_snapshot_import", error))?;
        }

        store_root::advance(&tx)?;
        tx.execute("DELETE FROM bm_event_log", [])
            .map_err(|error| Error::storage("store_event_log", error))?;
        for ((event_id, raw), event) in encoded_events.into_iter().zip(events) {
            tx.execute(
                "INSERT INTO bm_event_log(event_id,event_json,protected) VALUES (?1,?2,?3)",
                params![
                    event_id,
                    raw,
                    crate::store_internal::engine::event_is_protected_owner(event)
                ],
            )
            .map_err(map_event_insert_error)?;
        }
        tx.commit()
            .map_err(|error| Error::storage("sqlite_store_snapshot_import", error))?;
        Ok(StoreSnapshotReplaceReport {
            json_deleted,
            blobs_deleted,
            events_imported: events.len(),
        })
    }
}

fn current_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

#[cfg(feature = "nonproduction-replay-harness")]
fn replay_harness_pause_after_begin_immediate() -> Result<()> {
    const FAILPOINT: &str = "after_begin_immediate_before_load_transaction_state";
    const HANDSHAKE: u8 = b'P';
    const RELEASE: u8 = b'C';

    if std::env::var_os("BM_SQLITE_TRANSACTION_FAILPOINT").as_deref()
        != Some(std::ffi::OsStr::new(FAILPOINT))
    {
        return Ok(());
    }

    let address = std::env::var("BM_SQLITE_TRANSACTION_FAILPOINT_ADDR").map_err(|error| {
        Error::config(
            "memory_write_transaction",
            format!("sqlite replay failpoint address is required: {error}"),
        )
    })?;
    let mut stream = TcpStream::connect(&address).map_err(|error| {
        Error::config(
            "memory_write_transaction",
            format!("connect sqlite replay failpoint {address}: {error}"),
        )
    })?;
    stream.write_all(&[HANDSHAKE]).map_err(|error| {
        Error::config(
            "memory_write_transaction",
            format!("announce sqlite replay failpoint: {error}"),
        )
    })?;
    stream.flush().map_err(|error| {
        Error::config(
            "memory_write_transaction",
            format!("flush sqlite replay failpoint: {error}"),
        )
    })?;
    let mut release = [0];
    stream.read_exact(&mut release).map_err(|error| {
        Error::config(
            "memory_write_transaction",
            format!("wait for sqlite replay failpoint release: {error}"),
        )
    })?;
    if release != [RELEASE] {
        return Err(Error::config(
            "memory_write_transaction",
            "unexpected sqlite replay failpoint release",
        ));
    }
    Ok(())
}

fn map_sqlite_storage_error(stage: &'static str, error: rusqlite::Error) -> Error {
    match error.sqlite_error_code() {
        Some(ErrorCode::DiskFull) => Error::storage(
            crate::store_internal::error::STORE_MEDIUM_CAPACITY_STAGE,
            error,
        ),
        _ => Error::storage(stage, error),
    }
}

fn map_transaction_error(stage: &'static str, error: rusqlite::Error) -> Error {
    match &error {
        rusqlite::Error::SqliteFailure(code, _)
            if matches!(
                code.code,
                ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked
            ) =>
        {
            Error::config("store_transaction_busy", error.to_string())
        }
        _ => map_sqlite_storage_error(stage, error),
    }
}

fn serialize_event(event: &MemoryStoreEvent) -> Result<String> {
    bm_core::compact_runtime::json::to_string(event)
        .map_err(|error| Error::config("store_event_log", error.to_string()))
}

#[cfg(feature = "nonproduction-replay-harness")]
fn count_retained_rows(
    connection: &Connection,
    table: &'static str,
    stage: &'static str,
    replaced_namespaces: &[&str],
) -> Result<usize> {
    let replaced = replaced_namespaces.iter().copied().collect_btree_set();
    let mut statement = connection
        .prepare(&format!("SELECT namespace FROM {table}"))
        .map_err(|error| Error::storage(stage, error))?;
    let rows = statement
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(|error| Error::storage(stage, error))?;
    let mut count = 0usize;
    for row in rows {
        let namespace = row.map_err(|error| Error::storage(stage, error))?;
        if !replaced.contains(namespace.as_str()) {
            count = count.saturating_add(1);
        }
    }
    Ok(count)
}

#[cfg(feature = "nonproduction-replay-harness")]
fn retained_blob_lengths(
    connection: &Connection,
    stage: &'static str,
    replaced_namespaces: &[&str],
) -> Result<Vec<usize>> {
    let replaced = replaced_namespaces.iter().copied().collect_btree_set();
    let mut statement = connection
        .prepare("SELECT namespace, length(value_blob) FROM bm_blob")
        .map_err(|error| Error::storage(stage, error))?;
    let rows = statement
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row_get_usize(row, 1)?))
        })
        .map_err(|error| Error::storage(stage, error))?;
    let mut lengths = Vec::new();
    for row in rows {
        let (namespace, len) = row.map_err(|error| Error::storage(stage, error))?;
        if !replaced.contains(namespace.as_str()) {
            lengths.push(len);
        }
    }
    Ok(lengths)
}

#[cfg(feature = "nonproduction-replay-harness")]
fn map_event_insert_error(error: rusqlite::Error) -> Error {
    if error.to_string().contains("UNIQUE") {
        Error::config("store_event_log", "duplicate event id")
    } else {
        Error::storage("store_event_log", error)
    }
}

#[cfg(test)]
mod tests;

mod archive_documents;
mod archive_publication;
#[cfg(not(feature = "target-esp"))]
mod archive_restore_rows;
mod archive_roots;
use archive_roots::{json_prefix_keys, read_scoped_json_exact};
mod admission;
mod atomic_turn_batch;
mod cell;
pub(crate) mod compact;
mod disk_capacity;
mod maintenance;
mod message_index;
mod metered_vfs;
pub(super) mod metrics;
mod open;
mod path;
mod perception_scope;
mod physical_header;
mod recovery;
pub(crate) mod repair;
mod repair_transcript;
mod scoped_events;
mod scoped_projection_ops;
pub(crate) mod soul_scope;
mod store_root;
mod transcript_index;
pub(crate) mod verify;
mod verify_factual;
mod verify_learning;
mod verify_perception;
mod verify_stream;
