//! Storage reports, mount modes, journal modes, and lock helpers.

#[cfg(not(feature = "target-esp"))]
use std::sync::{Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard};

use serde::{Deserialize, Serialize};

#[cfg(not(feature = "target-esp"))]
use bm_core::{Error, Result};

pub(crate) const STORE_MEDIUM_CAPACITY_STAGE: &str = "store_medium_capacity";

#[cfg(not(feature = "target-esp"))]
pub(crate) fn lock_mutex<'a, T>(
    mutex: &'a Mutex<T>,
    stage: &'static str,
    code: &'static str,
) -> Result<MutexGuard<'a, T>> {
    mutex.lock().map_err(|_| Error::config_code(stage, code))
}

#[cfg(not(feature = "target-esp"))]
pub(crate) fn read_rwlock<'a, T>(
    lock: &'a RwLock<T>,
    stage: &'static str,
    code: &'static str,
) -> Result<RwLockReadGuard<'a, T>> {
    lock.read().map_err(|_| Error::config_code(stage, code))
}

#[cfg(not(feature = "target-esp"))]
pub(crate) fn write_rwlock<'a, T>(
    lock: &'a RwLock<T>,
    stage: &'static str,
    code: &'static str,
) -> Result<RwLockWriteGuard<'a, T>> {
    lock.write().map_err(|_| Error::config_code(stage, code))
}

/// SQLite journaling and durability policy.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SqliteJournalMode {
    /// Native SQLite WAL with 1 writer and concurrent read-only connection pool.
    #[default]
    Wal,
    /// Single-file strict erasure mode (`journal_mode=DELETE` + `secure_delete=ON`).
    DeleteStrict,
}

impl SqliteJournalMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Wal => "wal",
            Self::DeleteStrict => "delete_strict",
        }
    }
}

/// Capacity observed during open. Subsequent writes respect the active budget lease.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StoreMountMode {
    ReadWrite,
    ReadOnlyCapacity,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoreRepairReport {
    pub checked: bool,
    pub repaired: bool,
    pub findings: Vec<String>,
}

impl StoreRepairReport {
    pub fn clean() -> Self {
        Self {
            checked: true,
            repaired: false,
            findings: Vec::new(),
        }
    }

    pub fn report_only(finding: impl Into<String>) -> Self {
        Self {
            checked: true,
            repaired: false,
            findings: vec![finding.into()],
        }
    }

    pub fn quota_pressure(
        plane: impl Into<String>,
        attempted: usize,
        limit: usize,
        operation: impl Into<String>,
        pressure_after_import: bool,
    ) -> Self {
        StoreQuotaViolation::new(plane, attempted, limit, operation)
            .with_pressure_after_import(pressure_after_import)
            .to_repair_report()
    }
}

impl Default for StoreRepairReport {
    fn default() -> Self {
        Self::clean()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoreQuotaViolation {
    pub plane: String,
    pub attempted: usize,
    pub limit: usize,
    pub operation: String,
    pub pressure_after_import: bool,
}

impl StoreQuotaViolation {
    pub fn new(
        plane: impl Into<String>,
        attempted: usize,
        limit: usize,
        operation: impl Into<String>,
    ) -> Self {
        Self {
            plane: plane.into(),
            attempted,
            limit,
            operation: operation.into(),
            pressure_after_import: false,
        }
    }

    pub fn with_pressure_after_import(mut self, pressure_after_import: bool) -> Self {
        self.pressure_after_import = pressure_after_import;
        self
    }

    pub fn to_repair_report(&self) -> StoreRepairReport {
        StoreRepairReport::report_only(format!(
            "quota_exceeded plane={} operation={} attempted={} limit={} pressure_after_import={} host_deletion_allowed=false",
            self.plane,
            self.operation,
            self.attempted,
            self.limit,
            self.pressure_after_import
        ))
    }
}

/// Real observable metadata collected when opening a SQLite store.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SqliteOpenObservation {
    pub created: bool,
    pub physical_store_id: [u8; 16],
    pub commit_generation: u64,
    pub journal_mode: SqliteJournalMode,
    pub main_file_bytes: u64,
    pub wal_file_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoreOpenReport {
    pub backend: String,
    pub schema_id: String,
    pub schema_version: u32,
    pub mount_mode: StoreMountMode,
    pub open_event_id: Option<String>,
    pub repair: StoreRepairReport,
    pub sqlite: Option<SqliteOpenObservation>,
}

impl StoreOpenReport {
    pub fn physical_store_id(&self) -> Option<[u8; 16]> {
        self.sqlite.map(|obs| obs.physical_store_id)
    }

    pub fn physical_store_id_hex(&self) -> Option<String> {
        let id = self.physical_store_id()?;
        let mut hex = String::with_capacity(32);
        for byte in id {
            use std::fmt::Write as _;
            let _ = write!(&mut hex, "{byte:02x}");
        }
        Some(hex)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SqliteVerificationFinding {
    pub stage: &'static str,
    pub namespace: Option<String>,
    pub row_id: Option<i64>,
    pub derived_index: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct SqliteVerificationReport {
    pub physical_complete: bool,
    pub logical_complete: bool,
    pub checked_json: u64,
    pub checked_blobs: u64,
    pub checked_events: u64,
    pub accounted_blob_bytes: u64,
    pub findings: Vec<SqliteVerificationFinding>,
    pub omitted_findings: u64,
}

impl SqliteVerificationReport {
    pub fn is_valid(&self) -> bool {
        self.physical_complete
            && self.logical_complete
            && self.findings.is_empty()
            && self.omitted_findings == 0
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SqliteRepairOutcome {
    pub repaired: bool,
    pub verification: SqliteVerificationReport,
}

#[cfg(not(feature = "target-esp"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SqliteCompactionReport {
    pub physical_store_id: [u8; 16],
    pub before_bytes: u64,
    pub after_bytes: u64,
    pub before_wal_bytes: u64,
    pub reclaimed_bytes: u64,
    pub checkpointed: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InMemoryMutationCapacity {
    pub serialized_bytes_before: u64,
    pub serialized_bytes_after: u64,
    pub blob_bytes_after: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SqliteMutationCapacity {
    pub main_file_bytes: u64,
    pub wal_file_bytes: u64,
    pub available_growth_bytes: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreMutationBudgetReport {
    pub kv_entries_after: usize,
    pub blob_bytes_after: usize,
    pub event_rows_after: usize,
    pub in_memory: Option<InMemoryMutationCapacity>,
    pub sqlite: Option<SqliteMutationCapacity>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreMutationBatchReport {
    pub transaction_id: String,
    pub admitted: bool,
    pub committed: bool,
    pub mutations: usize,
    pub events: usize,
    pub changed_json: usize,
    pub changed_blobs: usize,
    #[serde(skip)]
    pub(crate) learning_work_enqueued: bool,
    pub budget_report: StoreMutationBudgetReport,
    pub event_ids: Vec<String>,
}
