//! Bounded metric event source materialization and hardened SQLite read-only event reader.
//!
//! Compiles cleanly on both `target-esp` (pure in-memory/paged materialization) and non-ESP
//! (`MemoryStorage` snapshot reader + preflight-verified read-only SQLite `bm_events` reader).

use std::io::{self, Write};

use bm_core::{Error, Result};

use crate::storage::config::StoreCapacityBudget;
use crate::storage::types::MemoryStoreEvent;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoreMetricEventSourceRead {
    pub events: Vec<MemoryStoreEvent>,
    pub accounted_snapshot_bytes: usize,
}

struct MetricEventByteCounter {
    total: usize,
    limit: usize,
}

impl Write for MetricEventByteCounter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let next = self
            .total
            .checked_add(bytes.len())
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "metric byte overflow"))?;
        if next > self.limit {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "runtime metric event source exceeds the active byte budget",
            ));
        }
        self.total = next;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(crate) fn materialize_metric_event_source(
    events: &[MemoryStoreEvent],
    capacity: StoreCapacityBudget,
) -> Result<StoreMetricEventSourceRead> {
    if events.len() > capacity.event_log_max_items {
        return Err(Error::config(
            "runtime_metrics_event_capacity",
            "runtime metric event source exceeds the active item budget",
        ));
    }
    let mut counter = MetricEventByteCounter {
        total: 0,
        limit: capacity.snapshot_max_bytes,
    };
    for event in events {
        serde_json::to_writer(&mut counter, event)
            .map_err(|error| Error::config("runtime_metrics_event_bytes", error.to_string()))?;
    }
    Ok(StoreMetricEventSourceRead {
        events: events.to_vec(),
        accounted_snapshot_bytes: counter.total,
    })
}

#[cfg(not(feature = "target-esp"))]
pub(crate) fn read_storage_metric_events(
    storage: &crate::storage::MemoryStorage,
    capacity: StoreCapacityBudget,
) -> Result<StoreMetricEventSourceRead> {
    let events = storage.with_snapshot(|snap| snap.read_events())?;
    materialize_metric_event_source(&events, capacity)
}

#[cfg(all(feature = "sqlite-store", not(feature = "target-esp")))]
mod sqlite_reader {
    use std::path::Path;
    use std::time::Duration;

    use bm_core::{Error, Result};
    use rusqlite::{Connection, OpenFlags};

    use crate::storage::config::StoreCapacityBudget;
    use crate::storage::schema::{STORE_SCHEMA_ID, STORE_SCHEMA_VERSION};
    use crate::storage::sqlite::ddl::SQLITE_APPLICATION_ID;
    use crate::storage::sqlite::preflight::{
        preflight_sqlite_existing, verify_unchanged_identity, SqlitePreflightMode,
    };
    use crate::storage::types::MemoryStoreEvent;

    use super::StoreMetricEventSourceRead;

    const STAGE: &str = "runtime_metrics_event_store";

    pub(crate) fn read_sqlite_metric_events(
        path: &Path,
        capacity: StoreCapacityBudget,
    ) -> Result<StoreMetricEventSourceRead> {
        let verified = preflight_sqlite_existing(path, SqlitePreflightMode::MetricSource)?;
        let mut conn = Connection::open_with_flags(
            &verified.canonical_path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )
        .map_err(|e| Error::storage(STAGE, e))?;
        conn.busy_timeout(Duration::from_secs(5))
            .map_err(|e| Error::storage(STAGE, e))?;
        conn.execute_batch("PRAGMA query_only = ON;")
            .map_err(|e| Error::storage(STAGE, e))?;

        let tx = conn.transaction().map_err(|e| Error::storage(STAGE, e))?;

        let app_id: i32 = tx
            .query_row("PRAGMA application_id", [], |row| row.get(0))
            .map_err(|e| Error::storage(STAGE, e))?;
        let user_version: u32 = tx
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .map_err(|e| Error::storage(STAGE, e))?;
        verify_unchanged_identity(path, &verified)?;
        if app_id != SQLITE_APPLICATION_ID || user_version != STORE_SCHEMA_VERSION {
            return Err(Error::config(
                STAGE,
                format!("unsupported SQLite header ({app_id:#x}, v{user_version})"),
            ));
        }

        let (schema_id, schema_version): (String, u32) = tx
            .query_row(
                "SELECT schema_id, schema_version FROM bm_meta WHERE id = 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .map_err(|e| Error::config(STAGE, format!("missing or unreadable bm_meta: {e}")))?;
        if schema_id != STORE_SCHEMA_ID || schema_version != STORE_SCHEMA_VERSION {
            return Err(Error::config(
                STAGE,
                format!("unsupported SQLite schema {schema_id} v{schema_version}"),
            ));
        }

        let row_limit =
            i64::try_from(capacity.event_log_max_items.saturating_add(1)).unwrap_or(i64::MAX);
        let (count_i64, bytes_i64): (i64, i64) = tx
            .query_row(
                "SELECT count(*), coalesce(sum(bytes), 0) FROM \
                 (SELECT octet_length(payload_json) AS bytes FROM bm_events ORDER BY seq ASC LIMIT ?1)",
                [row_limit],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .map_err(|e| Error::storage(STAGE, e))?;

        let count = usize::try_from(count_i64).map_err(|_| {
            Error::config(
                "runtime_metrics_event_capacity",
                "runtime metric event count exceeds the platform address space",
            )
        })?;
        let accounted_snapshot_bytes = usize::try_from(bytes_i64).map_err(|_| {
            Error::config(
                "runtime_metrics_event_bytes",
                "runtime metric event bytes exceed the platform address space",
            )
        })?;
        if count > capacity.event_log_max_items {
            return Err(Error::config(
                "runtime_metrics_event_capacity",
                "runtime metric event source exceeds the active item budget",
            ));
        }
        if accounted_snapshot_bytes > capacity.snapshot_max_bytes {
            return Err(Error::config(
                "runtime_metrics_event_bytes",
                "runtime metric event source exceeds the active byte budget",
            ));
        }

        let mut stmt = tx
            .prepare(
                "SELECT CASE WHEN octet_length(event_id) <= octet_length(payload_json) \
                 THEN event_id END, payload_json FROM bm_events ORDER BY seq ASC",
            )
            .map_err(|e| Error::storage(STAGE, e))?;
        let rows = stmt
            .query_map([], |row| {
                Ok((row.get::<_, Option<String>>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(|e| Error::storage(STAGE, e))?;

        let mut events = Vec::with_capacity(count);
        let mut observed_bytes = 0usize;
        for row in rows {
            let (stored_id, raw) = row.map_err(|e| Error::storage(STAGE, e))?;
            let stored_id = stored_id.ok_or_else(|| {
                Error::config(STAGE, "stored event identity exceeds payload byte bound")
            })?;
            observed_bytes = observed_bytes.checked_add(raw.len()).ok_or_else(|| {
                Error::config(
                    "runtime_metrics_event_bytes",
                    "runtime metric event byte count overflow",
                )
            })?;
            let event: MemoryStoreEvent =
                serde_json::from_str(&raw).map_err(|e| Error::config(STAGE, e.to_string()))?;
            event.validate_current_schema(STAGE)?;
            if event.event_id != stored_id {
                return Err(Error::config(STAGE, "stored event identity mismatch"));
            }
            events.push(event);
        }
        drop(stmt);
        if events.len() != count || observed_bytes != accounted_snapshot_bytes {
            return Err(Error::config(
                STAGE,
                "runtime metric SQLite source changed during its bounded read",
            ));
        }
        let _ = tx.rollback();
        Ok(StoreMetricEventSourceRead {
            events,
            accounted_snapshot_bytes,
        })
    }
}

#[cfg(all(feature = "sqlite-store", not(feature = "target-esp")))]
pub(crate) fn read_sqlite_metric_events(
    path: &std::path::Path,
    capacity: StoreCapacityBudget,
) -> Result<StoreMetricEventSourceRead> {
    sqlite_reader::read_sqlite_metric_events(path, capacity)
}
