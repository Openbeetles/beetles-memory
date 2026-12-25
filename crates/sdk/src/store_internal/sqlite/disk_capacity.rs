use bm_core::{Error, Result};
use rusqlite::{Connection, Transaction, TransactionBehavior};

use super::{map_sqlite_storage_error, metered_vfs::Meter};
use crate::store_internal::error::STORE_MEDIUM_CAPACITY_STAGE;
use crate::store_internal::mutation::SqliteMutationCapacity;

const PAGER_STAGE: &str = "sqlite_store_pager";
const SQLITE_MAX_PAGE_NUMBER: u64 = 0xffff_fffe;

pub(super) fn configure_write_connection(db: &Connection) -> Result<()> {
    let journal: String = db
        .pragma_query_value(Some("main"), "journal_mode", |row| row.get(0))
        .map_err(|error| map_sqlite_storage_error(PAGER_STAGE, error))?;
    if journal != "delete" {
        return Err(Error::config(
            PAGER_STAGE,
            "SQLite writes require DELETE journal mode",
        ));
    }
    let secure: i64 = db
        .pragma_update_and_check(Some("main"), "secure_delete", "ON", |r| r.get(0))
        .map_err(|e| map_sqlite_storage_error(PAGER_STAGE, e))?;
    if secure != 1 {
        return Err(Error::config_code(PAGER_STAGE, "secure_delete_required"));
    }
    // Ordinary writes only touch the main database. Disabling
    // dirty-page spills keeps the rollback journal in a single segment.
    // SQLite also uses temp_store for temporary b-trees and statement
    // subjournals. Dirty pages are retained in memory until commit.
    db.execute_batch("PRAGMA temp_store=MEMORY; PRAGMA cache_spill=OFF;")
        .map_err(|error| map_sqlite_storage_error(PAGER_STAGE, error))
}

fn main_page_count(db: &Connection) -> Result<u32> {
    db.pragma_query_value(Some("main"), "page_count", |row| row.get(0))
        .map_err(|error| map_sqlite_storage_error(PAGER_STAGE, error))
}

/// Own the budget alongside SQLite's transaction. Fields drop in declaration
/// order, so every early return finishes SQLite's rollback before disarming.
pub(super) struct WriteTransaction<'db> {
    transaction: Transaction<'db>,
    fence: WriteFence<'db>,
}

pub(super) struct WriteFence<'db> {
    db: &'db Connection,
    meter: Meter,
    armed: bool,
}

impl<'db> WriteFence<'db> {
    pub(super) fn new(db: &'db Connection) -> Result<Self> {
        Ok(Self {
            db,
            meter: Meter::for_connection(db)?,
            armed: false,
        })
    }

    pub(super) fn reserve(
        &mut self,
        budget: impl FnOnce(u64, u64) -> Result<Option<u64>>,
    ) -> Result<()> {
        self.armed = reserve(self.db, &self.meter, budget)?;
        Ok(())
    }

    pub(super) fn begin(
        self,
        map_error: impl FnOnce(rusqlite::Error) -> Error,
    ) -> Result<WriteTransaction<'db>> {
        // The Store owns the exclusive connection mutex throughout this scope.
        // An immutable connection borrow also lets the fence restore its PRAGMA
        // after rusqlite consumes the transaction in commit or rollback.
        let transaction = Transaction::new_unchecked(self.db, TransactionBehavior::Immediate)
            .map_err(map_error)?;
        if !self.armed {
            // A peer can win EXCLUSIVE after a prior automatic rollback.
            // Restore under this writer's lock before exposing the transaction,
            // including to an unmetered nonproduction caller.
            self.meter
                .restore_page_limit(self.db)
                .map_err(|error| map_sqlite_storage_error(PAGER_STAGE, error))?;
        }
        Ok(WriteTransaction {
            transaction,
            fence: self,
        })
    }
}

impl Drop for WriteFence<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.meter.disarm();
        }
        let _ = self.meter.restore_page_limit(self.db);
    }
}

impl<'db> std::ops::Deref for WriteTransaction<'db> {
    type Target = Transaction<'db>;
    fn deref(&self) -> &Self::Target {
        &self.transaction
    }
}

impl WriteTransaction<'_> {
    pub(super) fn reserve(
        &mut self,
        budget: impl FnOnce(u64, u64) -> Result<Option<u64>>,
    ) -> Result<()> {
        self.fence.reserve(budget)
    }

    pub(super) fn commit(
        self,
        map_error: impl FnOnce(rusqlite::Error) -> Error,
    ) -> Result<Option<SqliteMutationCapacity>> {
        self.fence
            .meter
            .restore_page_limit(self.fence.db)
            .and_then(|_| self.transaction.commit())
            .map_err(map_error)?;
        self.fence
            .armed
            .then(|| self.fence.meter.report())
            .transpose()
    }
}

/// Keep the meter armed while SQLite commits or rolls back. A successful
/// receipt includes header and page writes performed inside COMMIT.
#[cfg(test)]
pub(super) fn commit(
    tx: Transaction<'_>,
    meter: Option<Meter>,
    map_error: impl FnOnce(rusqlite::Error) -> Error,
) -> Result<Option<SqliteMutationCapacity>> {
    tx.commit().map_err(map_error)?;
    meter.as_ref().map(Meter::report).transpose()
}

/// Existing stores hold BEGIN IMMEDIATE. A freshly claimed empty database
/// must arm before BEGIN itself, because SQLite initializes page 1 there.
#[cfg(test)]
pub(super) fn reserve_write(
    tx: &Connection,
    growth_budget: impl FnOnce(u64, u64) -> Result<Option<u64>>,
) -> Result<Option<Meter>> {
    let meter = Meter::for_connection(tx)?;
    let armed = reserve(tx, &meter, growth_budget)?;
    Ok(armed.then_some(meter))
}

pub(super) fn reserve(
    tx: &Connection,
    meter: &Meter,
    growth_budget: impl FnOnce(u64, u64) -> Result<Option<u64>>,
) -> Result<bool> {
    let page_size: u32 = tx
        .pragma_query_value(Some("main"), "page_size", |row| row.get(0))
        .map_err(|error| map_sqlite_storage_error(PAGER_STAGE, error))?;
    let initial_pages = main_page_count(tx)?;
    let current_main_bytes = u64::from(initial_pages) * u64::from(page_size);
    let unit = meter.allocation_unit()?;
    let Some(available_growth_bytes) = growth_budget(current_main_bytes, unit.get())? else {
        return Ok(false);
    };

    if available_growth_bytes == 0 {
        return Err(Error::config(
            STORE_MEDIUM_CAPACITY_STAGE,
            "SQLite has no space above the storage floor",
        ));
    }
    // Reject impossible growth in the b-tree before SQLite dirties more
    // pages. The VFS shares this allowance with the actual journal writes.
    let limit = (u64::from(initial_pages) + available_growth_bytes / u64::from(page_size))
        .min(SQLITE_MAX_PAGE_NUMBER) as u32;
    // A zero argument would query the existing limit instead of enforcing it.
    if limit == 0 {
        return Err(Error::config(
            STORE_MEDIUM_CAPACITY_STAGE,
            "SQLite has no capacity for the first database page",
        ));
    }
    let prior: u32 = tx
        .pragma_query_value(Some("main"), "max_page_count", |row| row.get(0))
        .map_err(|error| map_sqlite_storage_error(PAGER_STAGE, error))?;
    if prior != limit {
        meter.remember_page_limit(prior)?;
    }
    let applied: u32 = tx
        .pragma_update_and_check(Some("main"), "max_page_count", limit, |row| row.get(0))
        .map_err(|error| map_sqlite_storage_error(PAGER_STAGE, error))?;
    if applied > limit {
        return Err(Error::config(
            PAGER_STAGE,
            "SQLite could not enforce the reserved page limit",
        ));
    }
    meter.begin(current_main_bytes, available_growth_bytes, unit)?;
    Ok(true)
}
