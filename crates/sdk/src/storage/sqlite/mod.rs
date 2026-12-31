//! Native SQLite backend: WAL + 1 writer / N read-only pool + `lifecycle_gate` maintenance lock.

pub(crate) mod archive_swap;
pub(crate) mod capacity;
pub(crate) mod ddl;
pub(crate) mod maintenance;
pub(crate) mod preflight;
pub(crate) mod queries;
pub(crate) mod tx;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::time::Duration;

use bm_core::budget::RuntimeBudgetAuthority;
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
#[cfg(test)]
use crate::storage::sqlite::archive_swap::replace_exact_scope_via_attach;
use crate::storage::sqlite::archive_swap::{ExactScopeSwapReport, ExactScopeSwapSpec};
use crate::storage::sqlite::capacity::{
    authority_growth_allowance, now_unix_secs, observe_sqlite_disk_bytes,
    observe_sqlite_file_sizes, sidecar_path,
};
use crate::storage::sqlite::ddl::{install_fresh_schema, SQLITE_APPLICATION_ID};
use crate::storage::sqlite::maintenance::{
    compact_drained_store, remove_file_if_present, repair_connection_atomic, verify_connection,
};
pub(crate) use crate::storage::sqlite::preflight::cleanup_sqlite_files;
use crate::storage::sqlite::preflight::{
    preflight_sqlite_path, verify_unchanged_identity, SqlitePreflightMode, SqlitePreflightOutcome,
};
use crate::storage::sqlite::queries::SqliteSnapshot;
use crate::storage::sqlite::tx::{commit_batch, replace_full_snapshot};
use crate::storage::types::{MemoryStoreEvent, StoreSnapshot, WriteBatch, WriteCommitReport};

const SQLITE_OPEN_STAGE: &str = "storage_sqlite_open";
fn open_err(e: rusqlite::Error) -> Error {
    Error::storage(SQLITE_OPEN_STAGE, e)
}
fn tx_err(e: rusqlite::Error) -> Error {
    Error::storage(STORAGE_TX_STAGE, e)
}
fn tx_cfg(e: impl std::fmt::Display) -> Error {
    Error::config(STORAGE_TX_STAGE, e.to_string())
}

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
    budget_authority: Arc<RuntimeBudgetAuthority>,
    physical_store_id: [u8; 16],
    open_report: StoreOpenReport,
    writer_readonly: AtomicBool,
    /// Outer maintenance gate: normal reads/writes take `.read()`; compaction takes `.write()`
    /// to drain and close all `ReadPool` and `writer` handles before atomic file replacement.
    lifecycle_gate: RwLock<()>,
    readers: ReadPool,
    writer: Mutex<Option<Connection>>,
}

impl SqliteBackend {
    pub(crate) fn open(
        config: &StoreBackendConfig,
        capacity: StoreCapacityBudget,
        mount_mode: StoreMountMode,
        budget_authority: Arc<RuntimeBudgetAuthority>,
    ) -> Result<Self> {
        let raw_path = config
            .data_path()
            .ok_or_else(|| Error::config(SQLITE_OPEN_STAGE, "sqlite backend requires data_path"))?
            .to_path_buf();

        let journal_mode = config.sqlite_journal_mode();
        let fsync = config.fsync();
        let lock_timeout = config.lock_timeout();
        let preflight = preflight_sqlite_path(&raw_path, SqlitePreflightMode::OnlineOpen)?;

        let (path, writer, created, physical_store_id, commit_generation) = match preflight {
            SqlitePreflightOutcome::CreateNew { canonical_path } => {
                let avail = authority_growth_allowance(&budget_authority, &canonical_path)?;
                if avail == 0 {
                    return Err(Error::config_code(
                        STORE_MEDIUM_CAPACITY_STAGE,
                        "filesystem_headroom_exhausted",
                    ));
                }
                let store_id = generate_store_id()?;
                let mut writer = open_write_connection(&canonical_path, lock_timeout)?;
                let init_res = (|| -> Result<()> {
                    install_fresh_schema(&mut writer, store_id, now_unix_secs())?;
                    configure_journal_pragmas(
                        &writer,
                        &canonical_path,
                        journal_mode,
                        fsync,
                        capacity,
                    )?;
                    if observe_sqlite_disk_bytes(&canonical_path) > avail {
                        return Err(Error::config_code(
                            STORE_MEDIUM_CAPACITY_STAGE,
                            "filesystem_headroom_exhausted",
                        ));
                    }
                    Ok(())
                })();
                if let Err(err) = init_res {
                    drop(writer);
                    cleanup_sqlite_files(&canonical_path);
                    return Err(err);
                }
                (canonical_path, writer, true, store_id, 0u64)
            }
            SqlitePreflightOutcome::Existing(verified) => {
                let canonical_path = verified.canonical_path.clone();
                if mount_mode == StoreMountMode::ReadOnlyCapacity {
                    let writer = open_readonly_connection(&canonical_path, lock_timeout)?;
                    verify_unchanged_identity(&raw_path, &verified)?;
                    let (store_id, gen) = verify_existing_schema(&writer)?;
                    (canonical_path, writer, false, store_id, gen)
                } else {
                    let writer = open_write_connection(&canonical_path, lock_timeout)?;
                    verify_unchanged_identity(&raw_path, &verified)?;
                    let (store_id, gen) = verify_existing_schema(&writer)?;
                    configure_journal_pragmas(
                        &writer,
                        &canonical_path,
                        journal_mode,
                        fsync,
                        capacity,
                    )?;
                    (canonical_path, writer, false, store_id, gen)
                }
            }
        };

        let readers = match journal_mode {
            SqliteJournalMode::Wal => {
                let pool_size = config
                    .sqlite_reader_pool_size()
                    .unwrap_or_else(default_reader_pool_size);
                match ReadPool::open(&path, pool_size, lock_timeout) {
                    Ok(pool) => pool,
                    Err(err) => {
                        if created {
                            drop(writer);
                            cleanup_sqlite_files(&path);
                        }
                        return Err(err);
                    }
                }
            }
            SqliteJournalMode::DeleteStrict => ReadPool::empty(),
        };

        let (main_file_bytes, wal_file_bytes) = observe_sqlite_file_sizes(&path);
        let open_report = StoreOpenReport {
            backend: config.backend().as_str().to_string(),
            schema_id: STORE_SCHEMA_ID.to_string(),
            schema_version: STORE_SCHEMA_VERSION,
            mount_mode,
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
            budget_authority,
            physical_store_id,
            open_report,
            writer_readonly: AtomicBool::new(mount_mode == StoreMountMode::ReadOnlyCapacity),
            lifecycle_gate: RwLock::new(()),
            writer: Mutex::new(Some(writer)),
            readers,
        })
    }

    fn read_gate(&self, stage: &'static str) -> Result<std::sync::RwLockReadGuard<'_, ()>> {
        read_rwlock(
            &self.lifecycle_gate,
            stage,
            "sqlite_lifecycle_lock_poisoned",
        )
    }

    fn write_gate(&self, stage: &'static str) -> Result<std::sync::RwLockWriteGuard<'_, ()>> {
        write_rwlock(
            &self.lifecycle_gate,
            stage,
            "sqlite_lifecycle_lock_poisoned",
        )
    }

    fn lock_writer(
        &self,
        stage: &'static str,
    ) -> Result<std::sync::MutexGuard<'_, Option<Connection>>> {
        lock_mutex(&self.writer, stage, "sqlite_writer_lock_poisoned")
    }

    fn upgrade_readonly_to_writable(&self, stage: &'static str) -> Result<()> {
        if !self.writer_readonly.load(Ordering::Acquire) {
            return Ok(());
        }
        let _write_gate = self.write_gate(stage)?;
        if !self.writer_readonly.load(Ordering::Acquire) {
            return Ok(());
        }
        if authority_growth_allowance(&self.budget_authority, &self.path)? == 0 {
            return Err(Error::config_code(
                STORE_MEDIUM_CAPACITY_STAGE,
                "store_mounted_read_only_capacity",
            ));
        }
        let mut guard = self.lock_writer(stage)?;
        self.readers.drain_and_close()?;
        *guard = None;
        let upgrade_res = (|| -> Result<Connection> {
            let conn = open_write_connection(&self.path, self.lock_timeout)?;
            configure_journal_pragmas(
                &conn,
                &self.path,
                self.journal_mode,
                self.fsync,
                self.capacity,
            )?;
            self.readers.reopen(&self.path, self.lock_timeout)?;
            Ok(conn)
        })();
        match upgrade_res {
            Ok(conn) => {
                *guard = Some(conn);
                self.writer_readonly.store(false, Ordering::Release);
                Ok(())
            }
            Err(err) => {
                *guard = open_readonly_connection(&self.path, self.lock_timeout).ok();
                let _ = self.readers.reopen(&self.path, self.lock_timeout);
                Err(err)
            }
        }
    }

    fn with_writer_ref<T>(
        &self,
        stage: &'static str,
        f: impl FnOnce(&Connection) -> Result<T>,
    ) -> Result<T> {
        let _gate = self.read_gate(stage)?;
        let guard = self.lock_writer(stage)?;
        let conn = guard
            .as_ref()
            .ok_or_else(|| Error::config_code(stage, "sqlite_writer_closed"))?;
        f(conn)
    }

    fn with_writer_mut<T>(
        &self,
        stage: &'static str,
        f: impl FnOnce(&mut Connection) -> Result<T>,
    ) -> Result<T> {
        if self.writer_readonly.load(Ordering::Acquire) {
            self.upgrade_readonly_to_writable(stage)?;
        }
        let _gate = self.read_gate(stage)?;
        let mut guard = self.lock_writer(stage)?;
        let conn = guard
            .as_mut()
            .ok_or_else(|| Error::config_code(stage, "sqlite_writer_closed"))?;
        f(conn)
    }

    #[cfg(test)]
    pub(crate) fn replace_exact_scope_from_staged_sqlite(
        &self,
        staged_db_path: &Path,
        spec: &ExactScopeSwapSpec<'_>,
    ) -> Result<ExactScopeSwapReport> {
        self.with_writer_mut(STORAGE_TX_STAGE, |conn| {
            replace_exact_scope_via_attach(
                conn,
                &self.path,
                &self.budget_authority,
                self.capacity,
                staged_db_path,
                spec,
            )
        })
    }

    pub(crate) fn replace_exact_scope_from_staged_sqlite_with_guard(
        &self,
        staged_db_path: &Path,
        spec: &ExactScopeSwapSpec<'_>,
        before_publish: impl FnOnce() -> Result<()>,
    ) -> Result<ExactScopeSwapReport> {
        self.with_writer_mut(STORAGE_TX_STAGE, |conn| {
            crate::storage::sqlite::archive_swap::replace_exact_scope_via_attach_with_guard(
                conn,
                &self.path,
                &self.budget_authority,
                self.capacity,
                staged_db_path,
                spec,
                before_publish,
            )
        })
    }

    pub(crate) fn run_if_generation_matches<T>(
        &self,
        expected_generation: u64,
        f: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        self.with_writer_ref("storage_archive", |conn| {
            let current: i64 = conn
                .query_row("SELECT generation FROM bm_meta WHERE id = 1", [], |r| {
                    r.get(0)
                })
                .map_err(tx_err)?;
            if current.max(0) as u64 != expected_generation {
                return Err(Error::conflict(
                    "storage_archive",
                    "source changed during archive export",
                ));
            }
            f()
        })
    }

    fn with_reader_conn<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        let _gate = self.read_gate(STORAGE_TX_STAGE)?;
        if self.journal_mode == SqliteJournalMode::Wal {
            let reader = self.readers.checkout()?;
            f(reader.conn())
        } else {
            let guard = self.lock_writer(STORAGE_TX_STAGE)?;
            let conn = guard
                .as_ref()
                .ok_or_else(|| Error::config_code(STORAGE_TX_STAGE, "sqlite_writer_closed"))?;
            f(conn)
        }
    }

    pub(crate) fn read_events_page(
        &self,
        after_seq: u64,
        max_bytes: usize,
        max_items: usize,
    ) -> Result<(Vec<(u64, MemoryStoreEvent)>, bool)> {
        if max_items == 0 {
            return Err(Error::invalid_input(
                STORAGE_TX_STAGE,
                "event page max_items must be positive",
            ));
        }
        let Ok(after_i64) = i64::try_from(after_seq) else {
            return Ok((Vec::new(), false));
        };
        self.with_reader_conn(|conn| {
            conn.execute_batch("BEGIN DEFERRED").map_err(tx_err)?;
            let res = (|| {
                let mut stmt = conn
                    .prepare_cached("SELECT seq, payload_json FROM bm_events WHERE seq > ?1 ORDER BY seq ASC LIMIT ?2")
                    .map_err(tx_err)?;
                let limit = i64::try_from(max_items.saturating_add(1)).unwrap_or(i64::MAX);
                let mut rows = stmt.query(rusqlite::params![after_i64, limit]).map_err(tx_err)?;
                let mut page = Vec::new();
                let mut bytes = 0usize;
                let mut has_more = false;
                while let Some(row) = rows.next().map_err(tx_err)? {
                    let seq: i64 = row.get(0).map_err(tx_err)?;
                    let raw: String = row.get(1).map_err(tx_err)?;
                    if raw.len() > max_bytes {
                        return Err(crate::storage::config::budget_error(format!(
                            "event payload bytes {} exceed page budget {max_bytes}",
                            raw.len()
                        )));
                    }
                    if page.len() >= max_items || bytes.saturating_add(raw.len()) > max_bytes {
                        has_more = true;
                        break;
                    }
                    let ev: MemoryStoreEvent = serde_json::from_str(&raw).map_err(tx_cfg)?;
                    bytes = bytes.saturating_add(raw.len());
                    page.push((seq.max(0) as u64, ev));
                }
                Ok((page, has_more))
            })();
            let _ = conn.execute_batch("ROLLBACK");
            res
        })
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
        self.with_writer_ref(SQLITE_OPEN_STAGE, |conn| {
            conn.pragma_query_value(Some("main"), pragma, |r| r.get(0))
                .map_err(open_err)
        })
    }
}

impl StorageBackend for SqliteBackend {
    fn open_report(&self) -> &StoreOpenReport {
        &self.open_report
    }

    fn is_read_only_capacity(&self) -> bool {
        self.writer_readonly.load(Ordering::Acquire)
    }

    fn capacity(&self) -> StoreCapacityBudget {
        self.capacity
    }

    fn with_snapshot(&self, f: &mut dyn FnMut(&dyn StorageSnapshot) -> Result<()>) -> Result<()> {
        self.with_reader_conn(|conn| {
            let snap = SqliteSnapshot::begin(conn)?;
            f(&snap)
        })
    }

    fn commit(&self, batch: WriteBatch) -> Result<WriteCommitReport> {
        validate_write_batch(&batch, self.capacity)?;
        self.with_writer_mut(STORAGE_TX_STAGE, |conn| {
            commit_batch(
                conn,
                &self.path,
                &self.budget_authority,
                self.capacity,
                batch,
            )
        })
    }

    fn replace_snapshot(&self, snapshot: StoreSnapshot) -> Result<()> {
        self.with_writer_mut(STORAGE_TX_STAGE, |conn| {
            replace_full_snapshot(
                conn,
                &self.path,
                &self.budget_authority,
                self.capacity,
                snapshot,
            )
        })
    }

    fn verify_sqlite(
        &self,
        domain_hook: Option<&dyn DomainMaintenanceHook>,
    ) -> Result<SqliteVerificationReport> {
        self.with_writer_ref(SQLITE_OPEN_STAGE, |conn| {
            verify_connection(conn, self.capacity, domain_hook)
        })
    }

    fn repair_sqlite(
        &self,
        domain_hook: Option<&dyn DomainMaintenanceHook>,
    ) -> Result<SqliteRepairOutcome> {
        self.with_writer_mut(SQLITE_OPEN_STAGE, |conn| {
            repair_connection_atomic(
                conn,
                &self.path,
                &self.budget_authority,
                self.capacity,
                domain_hook,
            )
        })
    }

    fn compact_sqlite(
        &self,
        domain_hook: Option<&dyn DomainMaintenanceHook>,
    ) -> Result<SqliteCompactionReport> {
        self.upgrade_readonly_to_writable(SQLITE_OPEN_STAGE)?;
        let _gate = self.write_gate(SQLITE_OPEN_STAGE)?;
        let mut writer_guard = self.lock_writer(SQLITE_OPEN_STAGE)?;

        // 1. Drain and close ALL read-only pool connections before verification and checkpointing.
        self.readers.drain_and_close()?;

        // 2. Verify inside the same exclusive write lock (zero TOCTOU), then checkpoint ->
        // VACUUM INTO -> verify -> close writer -> atomic rename -> remove sidecars.
        let compact_res = (|| -> Result<SqliteCompactionReport> {
            let conn = writer_guard.as_ref().ok_or_else(|| {
                Error::storage(
                    SQLITE_OPEN_STAGE,
                    std::io::Error::other("sqlite writer connection is closed"),
                )
            })?;
            let report = verify_connection(conn, self.capacity, domain_hook)?;
            if !report.is_valid() {
                return Err(Error::config_code(
                    "storage_sqlite_maintenance",
                    "sqlite_compaction_requires_verified_store",
                ));
            }
            compact_drained_store(
                &mut writer_guard,
                &self.path,
                &self.budget_authority,
                self.physical_store_id,
                self.fsync,
            )
        })();

        // 3. Always restore writer & read pool cleanly (even if verification or compaction aborted).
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
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .map_err(open_err)?;
    conn.busy_timeout(lock_timeout).map_err(open_err)?;
    Ok(conn)
}

fn open_readonly_connection(path: &Path, lock_timeout: Duration) -> Result<Connection> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .map_err(open_err)?;
    conn.busy_timeout(lock_timeout).map_err(open_err)?;
    conn.execute_batch("PRAGMA query_only = ON;")
        .map_err(open_err)?;
    Ok(conn)
}

fn open_code(code: &'static str) -> Error {
    Error::config_code(SQLITE_OPEN_STAGE, code)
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
                .map_err(open_err)?;
            if !actual.eq_ignore_ascii_case("wal") {
                return Err(open_code("sqlite_wal_mode_unavailable"));
            }
            conn.execute_batch(&format!(
                "PRAGMA synchronous = {sync_mode}; PRAGMA foreign_keys = ON; PRAGMA wal_autocheckpoint = 1000; PRAGMA journal_size_limit = {journal_limit};"
            ))
            .map_err(open_err)?;
        }
        SqliteJournalMode::DeleteStrict => {
            let current: String = conn
                .pragma_query_value(Some("main"), "journal_mode", |r| r.get(0))
                .map_err(open_err)?;
            if current.eq_ignore_ascii_case("wal") {
                let busy: i64 = conn
                    .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))
                    .map_err(open_err)?;
                if busy != 0 {
                    return Err(open_code("wal_checkpoint_busy_during_mode_switch"));
                }
            }
            let actual: String = conn
                .pragma_update_and_check(Some("main"), "journal_mode", "DELETE", |r| r.get(0))
                .map_err(open_err)?;
            if !actual.eq_ignore_ascii_case("delete") {
                return Err(open_code("sqlite_delete_mode_unavailable"));
            }
            let secure: i64 = conn
                .pragma_update_and_check(Some("main"), "secure_delete", "ON", |r| r.get(0))
                .map_err(open_err)?;
            if secure != 1 {
                return Err(open_code("secure_delete_required"));
            }
            conn.execute_batch("PRAGMA synchronous = FULL; PRAGMA foreign_keys = ON;")
                .map_err(open_err)?;
            remove_file_if_present(&sidecar_path(path, "-wal"), SQLITE_OPEN_STAGE)?;
            remove_file_if_present(&sidecar_path(path, "-shm"), SQLITE_OPEN_STAGE)?;
        }
    }
    Ok(())
}

fn verify_existing_schema(conn: &Connection) -> Result<([u8; 16], u64)> {
    let app_id: i32 = conn
        .pragma_query_value(Some("main"), "application_id", |r| r.get(0))
        .map_err(open_err)?;
    let user_version: u32 = conn
        .pragma_query_value(Some("main"), "user_version", |r| r.get(0))
        .map_err(open_err)?;
    if app_id != SQLITE_APPLICATION_ID || user_version != STORE_SCHEMA_VERSION {
        return Err(open_code("unsupported_store_schema_version"));
    }
    let (schema_id, schema_version, store_id_vec, generation): (String, u32, Vec<u8>, i64) = conn
        .query_row(
            "SELECT schema_id, schema_version, store_id, generation FROM bm_meta WHERE id = 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .map_err(|_| open_code("unsupported_store_schema_version"))?;
    if schema_id != STORE_SCHEMA_ID || schema_version != STORE_SCHEMA_VERSION {
        return Err(open_code("unsupported_store_schema_version"));
    }
    let store_id: [u8; 16] = store_id_vec
        .try_into()
        .map_err(|_| open_code("invalid_store_id_length"))?;
    Ok((store_id, generation.max(0) as u64))
}

fn generate_store_id() -> Result<[u8; 16]> {
    let mut id = [0u8; 16];
    getrandom::fill(&mut id)
        .map_err(|e| Error::config(SQLITE_OPEN_STAGE, format!("random store_id failed: {e}")))?;
    Ok(id)
}
