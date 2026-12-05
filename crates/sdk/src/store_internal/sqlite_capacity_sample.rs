use std::io::ErrorKind;
use std::path::Path;

use super::error::STORE_MEDIUM_CAPACITY_STAGE;
use bm_core::budget::RuntimeBudgetReport;
use bm_core::resource::StoreFileSample;
use bm_core::{Error, Result};
use rusqlite::{Connection, OpenFlags};

/// The read transaction keeps the committed page count stable until the host's
/// filesystem observation has completed. A concurrently created file can only
/// consume space relative to the zero baseline.
struct MainFileSample {
    bytes: u64,
    _read_transaction: Option<Connection>,
}

impl StoreFileSample for MainFileSample {
    fn committed_bytes(&self) -> u64 {
        self.bytes
    }
}

pub(super) fn begin(path: &Path) -> Option<Box<dyn StoreFileSample>> {
    super::sqlite::validate_sqlite_physical_open_preflight(path).ok()?;
    match path.symlink_metadata() {
        Err(error) if error.kind() == ErrorKind::NotFound => {
            return Some(Box::new(MainFileSample {
                bytes: 0,
                _read_transaction: None,
            }));
        }
        Ok(metadata) if metadata.is_file() => {}
        _ => return None,
    }
    let connection = Connection::open_with_flags(
        path.canonicalize().ok()?,
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .ok()?;
    connection.execute_batch("BEGIN DEFERRED").ok()?;
    let pages: u32 = connection
        .query_row("PRAGMA main.page_count", [], |row| row.get(0))
        .ok()?;
    let page_size: u32 = connection
        .query_row("PRAGMA main.page_size", [], |row| row.get(0))
        .ok()?;
    Some(Box::new(MainFileSample {
        bytes: u64::from(pages) * u64::from(page_size),
        _read_transaction: Some(connection),
    }))
}

#[derive(Clone, Copy, Debug)]
pub(super) struct SqliteWriteSample {
    main_file_bytes: Option<u64>,
    writable_growth_bytes: Option<u64>,
    pub(super) recovery_available_bytes: Option<u64>,
}

impl SqliteWriteSample {
    pub(super) fn from_report(report: &RuntimeBudgetReport) -> Self {
        Self {
            main_file_bytes: report.resource_snapshot.sampled_store_file_bytes,
            recovery_available_bytes: report.filesystem_headroom.map(|s| s.available_bytes),
            writable_growth_bytes: report
                .filesystem_headroom
                .map(|space| space.writable_growth_bytes),
        }
    }

    pub(super) fn remaining(
        self,
        current_main_bytes: u64,
        allocation_unit_bytes: u64,
    ) -> Result<u64> {
        let (Some(baseline), Some(allowance)) = (self.main_file_bytes, self.writable_growth_bytes)
        else {
            return Err(Error::config(
                STORE_MEDIUM_CAPACITY_STAGE,
                "filesystem headroom or committed store size unavailable",
            ));
        };
        if current_main_bytes < baseline || allocation_unit_bytes == 0 {
            return Err(Error::config(
                STORE_MEDIUM_CAPACITY_STAGE,
                "database shrank or its allocation unit is unavailable; refresh required",
            ));
        }
        let growth = (current_main_bytes.div_ceil(allocation_unit_bytes)
            - baseline.div_ceil(allocation_unit_bytes))
        .saturating_mul(allocation_unit_bytes);
        Ok(allowance.saturating_sub(growth))
    }
}
