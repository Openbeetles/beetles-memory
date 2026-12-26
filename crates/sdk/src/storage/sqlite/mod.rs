//! Native SQLite backend: WAL + 1 writer / N read-only pool + `lifecycle_gate` maintenance lock.

pub(crate) mod capacity;
pub(crate) mod ddl;
pub(crate) mod maintenance;
pub(crate) mod queries;
pub(crate) mod tx;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use bm_core::{Error, Result};
use rusqlite::{Connection, OpenFlags};

use crate::storage::backend::{
    validate_write_batch, DomainMaintenanceHook, StorageBackend, StorageSnapshot, STORAGE_TX_STAGE,
};
use crate::storage::config::{StoreBackendConfig, StoreCapacityBudget};
use crate::storage::error::{
    lock_mutex, read_rwlock, write_rwlock, SqliteCompactionReport, SqliteJournalMode,
    SqliteOpenObservation, SqliteRepairOutcome, SqliteVerificationReport, StoreMountMode,
    StoreOpenReport, StoreRepairReport, STORE_MEDIUM_CAPACITY_STAGE,
};
use crate::storage::schema::{STORE_SCHEMA_ID, STORE_SCHEMA_VERSION};
use crate::storage::sqlite::capacity::{observe_sqlite_file_sizes, sidecar_path};
use crate::storage::sqlite::ddl::{install_fresh_schema, SQLITE_APPLICATION_ID};
use crate::storage::sqlite::maintenance::{
    compact_drained_store, rebuild_transcript_term_indexes, remove_file_if_present,
    verify_connection,
};
use crate::storage::sqlite::queries::SqliteSnapshot;
use crate::storage::sqlite::tx::{commit_batch, replace_full_snapshot, replace_scope_via_attach};
use crate::storage::types::{StoreSnapshot, WriteBatch, WriteCommitReport};

const SQLITE_OPEN_STAGE: &str = "storage_sqlite_open";

struct ReadPoolInner {
    idle: Vec<Connection>,
    live_count: usize,
}

struct ReadPool {
    inner: Mutex<ReadPoolInner>,
    available: Condvar,
    target_size: usize,
}

impl ReadPool {
    fn open(path: &Path, size: usize, lock_timeout: Duration) -> Result<Self> {
        let mut conns = Vec::with_capacity(size);
        for _ in 0..size {
            conns.push(open_readonly_connection(path, lock_timeout)?);
        }
        Ok(Self {
            inner: Mutex::new(ReadPoolInner {
                live_count: conns.len(),
                idle: conns,
            }),
            available: Condvar::new(),
            target_size: size,
        })
    }

    fn empty() -> Self {
        Self {
            inner: Mutex::new(ReadPoolInner {
                idle: Vec::new(),
                live_count: 0,
            }),
            available: Condvar::new(),
            target_size: 0,
        }
    }

    fn checkout(&self) -> Result<PooledReader<'_>> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| Error::config_code(SQLITE_OPEN_STAGE, "sqlite_read_pool_poisoned"))?;
        loop {
            if let Some(conn) = guard.idle.pop() {
                return Ok(PooledReader {
                    pool: self,
                    conn: Some(conn),
                });
            }
            if guard.live_count == 0 {
                return Err(Error::config_code(
                    SQLITE_OPEN_STAGE,
                    "sqlite_read_pool_unavailable",
                ));
            }
            guard = self
                .available
                .wait(guard)
                .map_err(|_| Error::config_code(SQLITE_OPEN_STAGE, "sqlite_read_pool_poisoned"))?;
        }
    }

    /// Must be called ONLY while `lifecycle_gate.write()` is held (so zero readers are checked out).
    fn drain_and_close(&self) -> Result<()> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| Error::config_code(SQLITE_OPEN_STAGE, "sqlite_read_pool_poisoned"))?;
        guard.idle.clear();
        guard.live_count = 0;
        self.available.notify_all();
        Ok(())
    }

    /// Rebuilds the pool after `compact_sqlite` while `lifecycle_gate.write()` is held.
    fn reopen(&self, path: &Path, lock_timeout: Duration) -> Result<()> {
        if self.target_size == 0 {
            return Ok(());
        }
        let mut fresh = Vec::with_capacity(self.target_size);
        for _ in 0..self.target_size {
            fresh.push(open_readonly_connection(path, lock_timeout)?);
        }
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| Error::config_code(SQLITE_OPEN_STAGE, "sqlite_read_pool_poisoned"))?;
        guard.live_count = fresh.len();
        guard.idle = fresh;
        self.available.notify_all();
        Ok(())
    }
}

struct PooledReader<'a> {
    pool: &'a ReadPool,
    conn: Option<Connection>,
}

impl PooledReader<'_> {
    fn conn(&self) -> &Connection {
        self.conn.as_ref().expect("pooled reader connection active")
    }
}

impl Drop for PooledReader<'_> {
    fn drop(&mut self) {
        if let Some(conn) = self.conn.take() {
            if let Ok(mut guard) = self.pool.inner.lock() {
                if conn.is_autocommit() {
                    guard.idle.push(conn);
                    self.pool.available.notify_one();
                } else {
                    drop(conn);
                    guard.live_count = guard.live_count.saturating_sub(1);
                    if guard.live_count == 0 {
                        self.pool.available.notify_all();
                    }
                }
            }
        }
    }
}

pub(crate) struct SqliteBackend {
    path: PathBuf,
    journal_mode: SqliteJournalMode,
    fsync: bool,
    lock_timeout: Duration,
    capacity: StoreCapacityBudget,
    physical_store_id: [u8; 16],
    open_report: StoreOpenReport,
    /// Outer maintenance gate: normal reads/writes take `.read()`; compaction takes `.write()`
    /// to drain and close all `ReadPool` and `writer` handles before atomic file replacement.
    lifecycle_gate: RwLock<()>,
    writer: Mutex<Option<Connection>>,
    readers: ReadPool,
}

impl SqliteBackend {
    pub(crate) fn open(
        config: &StoreBackendConfig,
        capacity: StoreCapacityBudget,
        mount_mode: StoreMountMode,
    ) -> Result<Self> {
        let path = config
            .data_path()
            .ok_or_else(|| Error::config(SQLITE_OPEN_STAGE, "sqlite backend requires data_path"))?
            .to_path_buf();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| Error::io(SQLITE_OPEN_STAGE, e))?;
        }

        let journal_mode = config.sqlite_journal_mode();
        let fsync = config.fsync();
        let lock_timeout = config.lock_timeout();
        let existed = path.exists() && fs::metadata(&path).map(|m| m.len() > 0).unwrap_or(false);

        let (writer, created, physical_store_id, commit_generation) = if !existed {
            let mut writer = open_write_connection(&path, lock_timeout)?;
            let store_id = generate_store_id()?;
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            install_fresh_schema(&mut writer, store_id, now)?;
            configure_journal_pragmas(&writer, &path, journal_mode, fsync, capacity)?;
            (writer, true, store_id, 0u64)
        } else if mount_mode == StoreMountMode::ReadOnlyCapacity {
            let writer = open_readonly_connection(&path, lock_timeout)?;
            let (store_id, gen) = verify_existing_schema(&writer)?;
            (writer, false, store_id, gen)
        } else {
            let writer = open_write_connection(&path, lock_timeout)?;
            let (store_id, gen) = verify_existing_schema(&writer)?;
            configure_journal_pragmas(&writer, &path, journal_mode, fsync, capacity)?;
            (writer, false, store_id, gen)
        };

        let readers = match journal_mode {
            SqliteJournalMode::Wal => {
                let pool_size = config
                    .sqlite_reader_pool_size()
                    .unwrap_or_else(default_reader_pool_size);
                ReadPool::open(&path, pool_size, lock_timeout)?
            }
            SqliteJournalMode::DeleteStrict => ReadPool::empty(),
        };

        let (main_file_bytes, wal_file_bytes) = observe_sqlite_file_sizes(&path);
        let open_report = StoreOpenReport {
            backend: config.backend().as_str().to_string(),
            schema_id: STORE_SCHEMA_ID.to_string(),
            schema_version: STORE_SCHEMA_VERSION,
            mount_mode,
            open_event_id: None,
            repair: StoreRepairReport::clean(),
            sqlite: Some(SqliteOpenObservation {
                created,
                physical_store_id,
                commit_generation,
                journal_mode,
                main_file_bytes,
                wal_file_bytes,
            }),
        };

        Ok(Self {
            path,
            journal_mode,
            fsync,
            lock_timeout,
            capacity,
            physical_store_id,
            open_report,
            lifecycle_gate: RwLock::new(()),
            writer: Mutex::new(Some(writer)),
            readers,
        })
    }

    pub(crate) fn replace_scope_from_staged_sqlite(
        &self,
        staged_db_path: &Path,
        key_prefix: &str,
        include_private: bool,
        expected_generation: u64,
    ) -> Result<u64> {
        if self.open_report.mount_mode == StoreMountMode::ReadOnlyCapacity {
            return Err(Error::config_code(
                STORE_MEDIUM_CAPACITY_STAGE,
                "store_mounted_read_only_capacity",
            ));
        }
        let _gate = read_rwlock(
            &self.lifecycle_gate,
            STORAGE_TX_STAGE,
            "sqlite_lifecycle_lock_poisoned",
        )?;
        let mut writer_guard = lock_mutex(
            &self.writer,
            STORAGE_TX_STAGE,
            "sqlite_writer_lock_poisoned",
        )?;
        let conn = writer_guard
            .as_mut()
            .ok_or_else(|| Error::config_code(STORAGE_TX_STAGE, "sqlite_writer_closed"))?;
        replace_scope_via_attach(
            conn,
            &self.path,
            self.capacity,
            staged_db_path,
            key_prefix,
            include_private,
            expected_generation,
        )
    }

    #[cfg(test)]
    pub(crate) fn test_drain_read_pool(&self) -> Result<()> {
        let _gate = write_rwlock(
            &self.lifecycle_gate,
            SQLITE_OPEN_STAGE,
            "sqlite_lifecycle_lock_poisoned",
        )?;
        self.readers.drain_and_close()
    }

    #[cfg(test)]
    pub(crate) fn test_query_writer_pragma_i64(&self, pragma: &str) -> Result<i64> {
        let _gate = read_rwlock(
            &self.lifecycle_gate,
            SQLITE_OPEN_STAGE,
            "sqlite_lifecycle_lock_poisoned",
        )?;
        let guard = lock_mutex(
            &self.writer,
            SQLITE_OPEN_STAGE,
            "sqlite_writer_lock_poisoned",
        )?;
        let conn = guard
            .as_ref()
            .ok_or_else(|| Error::config_code(SQLITE_OPEN_STAGE, "sqlite_writer_closed"))?;
        conn.pragma_query_value(Some("main"), pragma, |r| r.get(0))
            .map_err(|e| Error::storage(SQLITE_OPEN_STAGE, e))
    }
}

impl StorageBackend for SqliteBackend {
    fn open_report(&self) -> &StoreOpenReport {
        &self.open_report
    }

    fn capacity(&self) -> StoreCapacityBudget {
        self.capacity
    }

    fn with_snapshot(&self, f: &mut dyn FnMut(&dyn StorageSnapshot) -> Result<()>) -> Result<()> {
        let _gate = read_rwlock(
            &self.lifecycle_gate,
            STORAGE_TX_STAGE,
            "sqlite_lifecycle_lock_poisoned",
        )?;
        if self.journal_mode == SqliteJournalMode::Wal {
            let reader = self.readers.checkout()?;
            let snap = SqliteSnapshot::begin(reader.conn())?;
            f(&snap)
        } else {
            let writer_guard = lock_mutex(
                &self.writer,
                STORAGE_TX_STAGE,
                "sqlite_writer_lock_poisoned",
            )?;
            let conn = writer_guard
                .as_ref()
                .ok_or_else(|| Error::config_code(STORAGE_TX_STAGE, "sqlite_writer_closed"))?;
            let snap = SqliteSnapshot::begin(conn)?;
            f(&snap)
        }
    }

    fn commit(&self, batch: WriteBatch) -> Result<WriteCommitReport> {
        if self.open_report.mount_mode == StoreMountMode::ReadOnlyCapacity {
            return Err(Error::config_code(
                STORE_MEDIUM_CAPACITY_STAGE,
                "store_mounted_read_only_capacity",
            ));
        }
        validate_write_batch(&batch, self.capacity)?;

        let _gate = read_rwlock(
            &self.lifecycle_gate,
            STORAGE_TX_STAGE,
            "sqlite_lifecycle_lock_poisoned",
        )?;
        let mut writer_guard = lock_mutex(
            &self.writer,
            STORAGE_TX_STAGE,
            "sqlite_writer_lock_poisoned",
        )?;
        let conn = writer_guard
            .as_mut()
            .ok_or_else(|| Error::config_code(STORAGE_TX_STAGE, "sqlite_writer_closed"))?;
        commit_batch(conn, &self.path, self.capacity, batch)
    }

    fn replace_snapshot(&self, snapshot: StoreSnapshot) -> Result<()> {
        if self.open_report.mount_mode == StoreMountMode::ReadOnlyCapacity {
            return Err(Error::config_code(
                STORE_MEDIUM_CAPACITY_STAGE,
                "store_mounted_read_only_capacity",
            ));
        }
        let _gate = read_rwlock(
            &self.lifecycle_gate,
            STORAGE_TX_STAGE,
            "sqlite_lifecycle_lock_poisoned",
        )?;
        let mut writer_guard = lock_mutex(
            &self.writer,
            STORAGE_TX_STAGE,
            "sqlite_writer_lock_poisoned",
        )?;
        let conn = writer_guard
            .as_mut()
            .ok_or_else(|| Error::config_code(STORAGE_TX_STAGE, "sqlite_writer_closed"))?;
        replace_full_snapshot(conn, &self.path, self.capacity, snapshot)
    }

    fn verify_sqlite(
        &self,
        domain_hook: Option<&dyn DomainMaintenanceHook>,
    ) -> Result<SqliteVerificationReport> {
        let _gate = read_rwlock(
            &self.lifecycle_gate,
            SQLITE_OPEN_STAGE,
            "sqlite_lifecycle_lock_poisoned",
        )?;
        let writer_guard = lock_mutex(
            &self.writer,
            SQLITE_OPEN_STAGE,
            "sqlite_writer_lock_poisoned",
        )?;
        let conn = writer_guard
            .as_ref()
            .ok_or_else(|| Error::config_code(SQLITE_OPEN_STAGE, "sqlite_writer_closed"))?;
        verify_connection(conn, domain_hook)
    }

    fn repair_sqlite(
        &self,
        domain_hook: Option<&dyn DomainMaintenanceHook>,
    ) -> Result<SqliteRepairOutcome> {
        if self.open_report.mount_mode == StoreMountMode::ReadOnlyCapacity {
            return Err(Error::config_code(
                STORE_MEDIUM_CAPACITY_STAGE,
                "store_mounted_read_only_capacity",
            ));
        }
        let _gate = read_rwlock(
            &self.lifecycle_gate,
            SQLITE_OPEN_STAGE,
            "sqlite_lifecycle_lock_poisoned",
        )?;
        let mut writer_guard = lock_mutex(
            &self.writer,
            SQLITE_OPEN_STAGE,
            "sqlite_writer_lock_poisoned",
        )?;
        let conn = writer_guard
            .as_mut()
            .ok_or_else(|| Error::config_code(SQLITE_OPEN_STAGE, "sqlite_writer_closed"))?;

        let initial = verify_connection(conn, domain_hook)?;
        if initial.is_valid() {
            return Ok(SqliteRepairOutcome {
                repaired: false,
                verification: initial,
            });
        }
        // Never mutate authoritative rows if physical integrity or authoritative payloads are corrupt.
        let only_derived = initial.physical_complete
            && initial.omitted_findings == 0
            && initial.findings.iter().all(|f| f.derived_index);
        if !only_derived {
            return Ok(SqliteRepairOutcome {
                repaired: false,
                verification: initial,
            });
        }

        rebuild_transcript_term_indexes(conn)?;
        if let Some(hook) = domain_hook {
            let plan = {
                let snap = SqliteSnapshot::begin(conn)?;
                hook.plan_domain_repairs(&snap)?
            };
            if let Some(batch) = plan {
                validate_write_batch(&batch, self.capacity)?;
                commit_batch(conn, &self.path, self.capacity, batch)?;
            }
        }
        let after = verify_connection(conn, domain_hook)?;
        Ok(SqliteRepairOutcome {
            repaired: after.is_valid(),
            verification: after,
        })
    }

    fn compact_sqlite(&self) -> Result<SqliteCompactionReport> {
        if self.open_report.mount_mode == StoreMountMode::ReadOnlyCapacity {
            return Err(Error::config_code(
                STORE_MEDIUM_CAPACITY_STAGE,
                "store_mounted_read_only_capacity",
            ));
        }
        // Acquire exclusive maintenance gate so zero concurrent readers or writers hold handles.
        let _gate = write_rwlock(
            &self.lifecycle_gate,
            SQLITE_OPEN_STAGE,
            "sqlite_lifecycle_lock_poisoned",
        )?;
        let mut writer_guard = lock_mutex(
            &self.writer,
            SQLITE_OPEN_STAGE,
            "sqlite_writer_lock_poisoned",
        )?;

        // 1. Drain and close ALL read-only pool connections before checkpointing.
        self.readers.drain_and_close()?;

        // 2. Checkpoint -> VACUUM INTO -> verify -> close writer -> atomic rename -> remove sidecars.
        let compact_res = compact_drained_store(
            &mut writer_guard,
            &self.path,
            self.physical_store_id,
            self.fsync,
        );

        // 3. Always restore writer & read pool cleanly (even if compaction aborted before closing).
        let reopen_res = (|| -> Result<()> {
            if writer_guard.is_none() {
                let conn = open_write_connection(&self.path, self.lock_timeout)?;
                configure_journal_pragmas(
                    &conn,
                    &self.path,
                    self.journal_mode,
                    self.fsync,
                    self.capacity,
                )?;
                *writer_guard = Some(conn);
            }
            self.readers.reopen(&self.path, self.lock_timeout)?;
            Ok(())
        })();

        match (compact_res, reopen_res) {
            (Ok(report), Ok(())) => Ok(report),
            (Err(err), _) => Err(err),
            (Ok(_), Err(reopen_err)) => Err(reopen_err),
        }
    }
}

fn default_reader_pool_size() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get().clamp(2, 4))
        .unwrap_or(2)
}

fn open_write_connection(path: &Path, lock_timeout: Duration) -> Result<Connection> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| Error::storage(SQLITE_OPEN_STAGE, e))?;
    conn.busy_timeout(lock_timeout)
        .map_err(|e| Error::storage(SQLITE_OPEN_STAGE, e))?;
    Ok(conn)
}

fn open_readonly_connection(path: &Path, lock_timeout: Duration) -> Result<Connection> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| Error::storage(SQLITE_OPEN_STAGE, e))?;
    conn.busy_timeout(lock_timeout)
        .map_err(|e| Error::storage(SQLITE_OPEN_STAGE, e))?;
    conn.execute_batch("PRAGMA query_only = ON;")
        .map_err(|e| Error::storage(SQLITE_OPEN_STAGE, e))?;
    Ok(conn)
}

fn configure_journal_pragmas(
    conn: &Connection,
    path: &Path,
    mode: SqliteJournalMode,
    fsync: bool,
    capacity: StoreCapacityBudget,
) -> Result<()> {
    match mode {
        SqliteJournalMode::Wal => {
            let sync_mode = if fsync { "FULL" } else { "NORMAL" };
            let journal_limit = (capacity.snapshot_max_bytes as i64).max(16 * 1024 * 1024);
            let actual: String = conn
                .pragma_update_and_check(Some("main"), "journal_mode", "WAL", |r| r.get(0))
                .map_err(|e| Error::storage(SQLITE_OPEN_STAGE, e))?;
            if !actual.eq_ignore_ascii_case("wal") {
                return Err(Error::config_code(
                    SQLITE_OPEN_STAGE,
                    "sqlite_wal_mode_unavailable",
                ));
            }
            conn.execute_batch(&format!(
                "PRAGMA synchronous = {sync_mode};
                 PRAGMA foreign_keys = ON;
                 PRAGMA wal_autocheckpoint = 1000;
                 PRAGMA journal_size_limit = {journal_limit};"
            ))
            .map_err(|e| Error::storage(SQLITE_OPEN_STAGE, e))?;
        }
        SqliteJournalMode::DeleteStrict => {
            let current: String = conn
                .pragma_query_value(Some("main"), "journal_mode", |r| r.get(0))
                .map_err(|e| Error::storage(SQLITE_OPEN_STAGE, e))?;
            if current.eq_ignore_ascii_case("wal") {
                let busy: i64 = conn
                    .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))
                    .map_err(|e| Error::storage(SQLITE_OPEN_STAGE, e))?;
                if busy != 0 {
                    return Err(Error::config_code(
                        SQLITE_OPEN_STAGE,
                        "wal_checkpoint_busy_during_mode_switch",
                    ));
                }
            }
            let actual: String = conn
                .pragma_update_and_check(Some("main"), "journal_mode", "DELETE", |r| r.get(0))
                .map_err(|e| Error::storage(SQLITE_OPEN_STAGE, e))?;
            if !actual.eq_ignore_ascii_case("delete") {
                return Err(Error::config_code(
                    SQLITE_OPEN_STAGE,
                    "sqlite_delete_mode_unavailable",
                ));
            }
            let secure: i64 = conn
                .pragma_update_and_check(Some("main"), "secure_delete", "ON", |r| r.get(0))
                .map_err(|e| Error::storage(SQLITE_OPEN_STAGE, e))?;
            if secure != 1 {
                return Err(Error::config_code(
                    SQLITE_OPEN_STAGE,
                    "secure_delete_required",
                ));
            }
            conn.execute_batch("PRAGMA synchronous = FULL; PRAGMA foreign_keys = ON;")
                .map_err(|e| Error::storage(SQLITE_OPEN_STAGE, e))?;
            remove_file_if_present(&sidecar_path(path, "-wal"), SQLITE_OPEN_STAGE)?;
            remove_file_if_present(&sidecar_path(path, "-shm"), SQLITE_OPEN_STAGE)?;
        }
    }
    Ok(())
}

fn verify_existing_schema(conn: &Connection) -> Result<([u8; 16], u64)> {
    let app_id: i32 = conn
        .pragma_query_value(Some("main"), "application_id", |r| r.get(0))
        .map_err(|e| Error::storage(SQLITE_OPEN_STAGE, e))?;
    let user_version: u32 = conn
        .pragma_query_value(Some("main"), "user_version", |r| r.get(0))
        .map_err(|e| Error::storage(SQLITE_OPEN_STAGE, e))?;
    if app_id != SQLITE_APPLICATION_ID || user_version != STORE_SCHEMA_VERSION {
        return Err(Error::config_code(
            SQLITE_OPEN_STAGE,
            "unsupported_store_schema_version",
        ));
    }
    let (schema_id, schema_version, store_id_vec, generation): (String, u32, Vec<u8>, i64) = conn
        .query_row(
            "SELECT schema_id, schema_version, store_id, generation FROM bm_meta WHERE id = 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .map_err(|_| Error::config_code(SQLITE_OPEN_STAGE, "unsupported_store_schema_version"))?;
    if schema_id != STORE_SCHEMA_ID || schema_version != STORE_SCHEMA_VERSION {
        return Err(Error::config_code(
            SQLITE_OPEN_STAGE,
            "unsupported_store_schema_version",
        ));
    }
    let store_id: [u8; 16] = store_id_vec
        .try_into()
        .map_err(|_| Error::config_code(SQLITE_OPEN_STAGE, "invalid_store_id_length"))?;
    Ok((store_id, generation.max(0) as u64))
}

fn generate_store_id() -> Result<[u8; 16]> {
    let mut id = [0u8; 16];
    getrandom::fill(&mut id)
        .map_err(|e| Error::config(SQLITE_OPEN_STAGE, format!("random store_id failed: {e}")))?;
    Ok(id)
}
