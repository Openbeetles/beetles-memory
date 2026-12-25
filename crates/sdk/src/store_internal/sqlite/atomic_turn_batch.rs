//! Lease the mounted connection to one synchronous batch. A retained callback
//! handle loses the connection when the batch finishes, including on unwind.
use super::*;
use std::ops::{Deref, DerefMut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread::{self, ThreadId};

const STAGE: &str = "sqlite_atomic_turn_batch";

pub(super) struct StoreConnection {
    slot: Mutex<Option<Connection>>,
    pub(super) batch: Option<Arc<Batch>>,
}

pub(super) struct ConnectionGuard<'a>(MutexGuard<'a, Option<Connection>>);

impl Deref for ConnectionGuard<'_> {
    type Target = Connection;

    fn deref(&self) -> &Connection {
        self.0.as_ref().expect("active SQLite connection guard")
    }
}

impl DerefMut for ConnectionGuard<'_> {
    fn deref_mut(&mut self) -> &mut Connection {
        self.0.as_mut().expect("active SQLite connection guard")
    }
}

impl StoreConnection {
    pub(super) fn mounted(db: Connection) -> Self {
        Self {
            slot: Mutex::new(Some(db)),
            batch: None,
        }
    }

    pub(super) fn lock(&self) -> Result<ConnectionGuard<'_>> {
        if self
            .batch
            .as_ref()
            .is_some_and(|batch| batch.owner != thread::current().id())
        {
            return Err(Error::config_code(STAGE, "batch_requires_calling_thread"));
        }
        let slot = self
            .slot
            .lock()
            .map_err(|e| Error::config(STAGE, e.to_string()))?;
        let db = slot
            .as_ref()
            .ok_or_else(|| Error::config_code(STAGE, "closed_connection"))?;
        if self.batch.is_some() && db.is_autocommit() {
            return Err(Error::config_code(STAGE, "batch_transaction_rolled_back"));
        }
        Ok(ConnectionGuard(slot))
    }
}

pub(super) struct Batch {
    owner: ThreadId,
    meter: metered_vfs::Meter,
    admission: OnceLock<StoreTransactionAdmission>,
    failed: AtomicBool,
}

impl Batch {
    pub(super) fn apply(
        &self,
        db: &Connection,
        store: &SqliteStoreEngine,
        request: &StoreTransactionRequest,
        admission: &StoreTransactionAdmission,
    ) -> Result<StoreTransactionReport> {
        if self.failed.swap(true, Ordering::Relaxed) {
            return Err(Error::config_code(STAGE, "batch_write_failed"));
        }
        admission.validate_inside_engine_fence(store.capacity, &store.admission_authority)?;
        if let Some(first) = self.admission.get() {
            if first.report_id() != admission.report_id() {
                return Err(Error::config_code(STAGE, "batch_admission_changed"));
            }
        } else {
            disk_capacity::reserve(db, &self.meter, |bytes, unit| {
                admission.sqlite_growth_budget(bytes, unit)
            })?;
            let _ = self.admission.set(admission.clone());
        }
        // Physical journal and main-file writes are metered through the outer COMMIT.
        // These private per-step receipts only describe their logical changes.
        let result = SqliteStoreEngine::apply_admitted_write(db, request, admission)?;
        self.failed.store(false, Ordering::Relaxed);
        Ok(result)
    }
}

struct Lease<'a> {
    home: MutexGuard<'a, Option<Connection>>,
    view: Arc<SqliteStoreEngine>,
    batch: Arc<Batch>,
}

impl Lease<'_> {
    fn finish(&self) -> Result<()> {
        let db = self.view.connection.lock()?;
        let batch = &self.batch;
        if batch.failed.load(Ordering::Relaxed) {
            return Err(Error::config_code(STAGE, "batch_write_failed"));
        }
        if let Some(admission) = batch.admission.get() {
            admission
                .validate_inside_engine_fence(self.view.capacity, &self.view.admission_authority)?;
        }
        batch
            .meter
            .restore_page_limit(&db)
            .and_then(|_| db.execute_batch("COMMIT"))
            .map_err(|e| map_transaction_error(STAGE, e))
    }
}

impl Drop for Lease<'_> {
    fn drop(&mut self) {
        let meter = &self.batch.meter;
        if let Ok(mut slot) = self.view.connection.slot.lock() {
            if let Some(db) = slot.take() {
                if !db.is_autocommit() {
                    let _ = db.execute_batch("ROLLBACK");
                }
                meter.disarm();
                let _ = meter.restore_page_limit(&db);
                // Never hand a live, uncommitted transaction back to the mount.
                if db.is_autocommit() {
                    *self.home = Some(db);
                }
            }
        } else {
            // Fail-closed: disarm meter and leave `*self.home = None`. SQLite closes
            // and rolls back any open transaction when `self.view` is dropped.
            meter.disarm();
        }
    }
}

impl SqliteStoreEngine {
    pub(super) fn run_atomic_turn_batch(
        &self,
        run: &mut dyn FnMut(Arc<dyn StoreEngine>) -> Result<()>,
    ) -> Result<()> {
        if self.connection.batch.is_some() {
            return Err(Error::config_code(STAGE, "nested_turn_batch"));
        }
        let mut home = self
            .connection
            .slot
            .lock()
            .map_err(|e| Error::config(STAGE, e.to_string()))?;
        let db = home
            .as_ref()
            .ok_or_else(|| Error::config_code(STAGE, "closed_connection"))?;
        let meter = metered_vfs::Meter::for_connection(db)?;
        let batch = Arc::new(Batch {
            owner: thread::current().id(),
            meter,
            admission: OnceLock::new(),
            failed: AtomicBool::new(false),
        });
        let view = Arc::new(Self {
            capacity: self.capacity,
            admission_authority: self.admission_authority.clone(),
            soul_certificate: self.soul_certificate.clone(),
            open_observation: self.open_observation,
            connection: StoreConnection {
                slot: Mutex::new(home.take()),
                batch: Some(batch.clone()),
            },
        });
        let lease = Lease { home, view, batch };
        {
            let slot = lease
                .view
                .connection
                .slot
                .lock()
                .map_err(|e| Error::config(STAGE, e.to_string()))?;
            let db = slot.as_ref().expect("leased SQLite connection");
            db.execute_batch("BEGIN IMMEDIATE")
                .map_err(|e| map_transaction_error(STAGE, e))?;
            lease
                .batch
                .meter
                .restore_page_limit(db)
                .map_err(|e| map_transaction_error(STAGE, e))?;
        }
        let outcome =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(lease.view.clone())));
        match outcome {
            Ok(result) => result.and_then(|()| lease.finish()),
            Err(panic) => {
                // Restore the connection before unwinding can poison its home mutex.
                drop(lease);
                std::panic::resume_unwind(panic)
            }
        }
    }
}

#[cfg(test)]
mod tests;
