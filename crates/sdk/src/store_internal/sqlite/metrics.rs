use super::*;

/// The manifest and the event log must refer to the same committed state,
/// including when another process is appending events during diagnostics.
pub(crate) fn read_external(
    path: &Path,
    capacity: StoreCapacityBudget,
) -> Result<StoreMetricEventSourceRead> {
    let _lease = maintenance::Lease::shared(path, std::time::Duration::ZERO)?;
    let identity = sqlite_file_identity(path)?.ok_or_else(|| {
        Error::config(
            "runtime_metrics_event_store_root",
            "SQLite metric source is missing",
        )
    })?;
    // Inspect the header before SQLite could initialize a WAL shared-memory file.
    // A live rollback journal belongs to the writer and is safe for a read transaction.
    validate_rollback_header(path, &identity)?;
    let mut connection = Connection::open_with_flags(
        &identity.canonical_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .map_err(|error| Error::storage("runtime_metrics_event_store", error))?;
    let read = connection
        .transaction()
        .map_err(|error| Error::storage("runtime_metrics_event_store", error))?;
    require_sqlite_file_identity(path, &identity)?;
    validate_sqlite_schema_inventory(&read)?;
    let manifest_bytes: usize = read
        .query_row(
            "SELECT coalesce(sum(bytes), 0) FROM
             (SELECT octet_length(manifest_json) AS bytes FROM bm_schema LIMIT 2)",
            [],
            |row| row_get_usize(row, 0),
        )
        .map_err(|error| Error::storage("runtime_metrics_event_store", error))?;
    let remaining = capacity
        .snapshot_max_bytes
        .checked_sub(manifest_bytes)
        .ok_or_else(|| {
            Error::config(
                "runtime_metrics_event_bytes",
                "manifest exceeds the remaining metric byte budget",
            )
        })?;
    read_store_manifest(&read, None)?.ok_or_else(|| {
        Error::config(
            "runtime_metrics_event_store",
            "missing SQLite store manifest",
        )
    })?;
    let mut result = read_events(
        &read,
        StoreCapacityBudget {
            snapshot_max_bytes: remaining,
            ..capacity
        },
    )?;
    result.accounted_snapshot_bytes += manifest_bytes;
    Ok(result)
}

pub(super) fn read_events(
    connection: &Connection,
    capacity: StoreCapacityBudget,
) -> Result<StoreMetricEventSourceRead> {
    // Read record lengths from SQLite's row metadata. One extra row proves
    // overflow even when the source contains far more history than this call allows.
    let row_limit =
        i64::try_from(capacity.event_log_max_items.saturating_add(1)).unwrap_or(i64::MAX);
    let (count, accounted_snapshot_bytes): (i64, i64) = connection
        .query_row(
            "SELECT count(*), coalesce(sum(bytes), 0) FROM
             (SELECT octet_length(event_json) AS bytes FROM bm_event_log LIMIT ?1)",
            [row_limit],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(|error| Error::storage("runtime_metrics_event_store", error))?;
    let count = usize::try_from(count).map_err(|_| {
        Error::config(
            "runtime_metrics_event_capacity",
            "runtime metric event count exceeds the platform address space",
        )
    })?;
    let accounted_snapshot_bytes = usize::try_from(accounted_snapshot_bytes).map_err(|_| {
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
    let mut statement = connection
        .prepare("SELECT CASE WHEN octet_length(event_id) <= octet_length(event_json) THEN event_id END, event_json FROM bm_event_log ORDER BY sequence ASC")
        .map_err(|error| Error::storage("runtime_metrics_event_store", error))?;
    let rows = statement
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(|error| Error::storage("runtime_metrics_event_store", error))?;
    let mut events = Vec::with_capacity(count);
    let mut observed_bytes = 0_usize;
    for row in rows {
        let (stored_id, raw) =
            row.map_err(|error| Error::storage("runtime_metrics_event_store", error))?;
        observed_bytes = observed_bytes.checked_add(raw.len()).ok_or_else(|| {
            Error::config(
                "runtime_metrics_event_bytes",
                "runtime metric event byte count overflow",
            )
        })?;
        let event = decode_current_event(&raw, "runtime_metrics_event_store")?;
        if event.event_id != stored_id {
            return Err(Error::config(
                "runtime_metrics_event_store",
                "stored event identity mismatch",
            ));
        }
        events.push(event);
    }
    if events.len() != count || observed_bytes != accounted_snapshot_bytes {
        return Err(Error::config(
            "runtime_metrics_event_store",
            "runtime metric SQLite source changed during its bounded read",
        ));
    }
    Ok(StoreMetricEventSourceRead {
        events,
        accounted_snapshot_bytes,
    })
}
