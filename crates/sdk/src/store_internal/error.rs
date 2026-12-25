#[cfg(not(feature = "target-esp"))]
use std::sync::{Mutex, MutexGuard};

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
        plane: impl AsRef<str>,
        attempted: usize,
        limit: usize,
        operation: impl AsRef<str>,
        pressure_after_import: bool,
    ) -> Self {
        StoreQuotaViolation::new(plane.as_ref(), attempted, limit, operation.as_ref())
            .with_pressure_after_import(pressure_after_import)
            .to_repair_report()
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

impl Default for StoreRepairReport {
    fn default() -> Self {
        Self::clean()
    }
}

/// Capacity observed during this open. Subsequent writes use the current resource lease.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StoreMountMode {
    ReadWrite,
    ReadOnlyCapacity,
}

/// Measurements of the SQLite pager admission on the opened Store connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SqliteOpenObservation {
    pub created: bool,
    pub physical_store_id: [u8; 16],
    pub commit_generation: u64,
    pub metadata_rows: u64,
    pub metadata_value_bytes: u64,
    pub database_pages_read: u64,
    pub recovered_journal_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoreOpenReport {
    pub backend: String,
    pub schema_id: String,
    pub schema_version: u32,
    pub mount_mode: StoreMountMode,
    /// Identity of the lifecycle event actually recorded by this open.
    pub open_event_id: Option<String>,
    pub repair: StoreRepairReport,
    pub sqlite: Option<SqliteOpenObservation>,
}

impl StoreOpenReport {
    /// Immutable 16-byte physical store instance identity for backends that persist one
    /// (`bm_store_root.store_id` on SQLite); returns `None` when not backed by a physical root.
    pub fn physical_store_id(&self) -> Option<[u8; 16]> {
        self.sqlite.map(|obs| obs.physical_store_id)
    }

    /// Lowercase 32-character hex representation of [`Self::physical_store_id`].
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

/// Read-only maintenance checks. Findings identify a lane and row without exposing stored content.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SqliteVerificationFinding {
    pub stage: &'static str,
    pub namespace: Option<String>,
    /// A participating physical row, when one is known. A group-level
    /// invariant can identify its owning scope even when the target is absent.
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

/// Repairs always recheck the complete governed post-image before commit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SqliteRepairOutcome {
    pub repaired: bool,
    pub verification: SqliteVerificationReport,
}
