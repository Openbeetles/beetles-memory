use super::*;
use crate::store_internal::error::SqliteRepairOutcome;
use crate::store_internal::snapshot::StoreSnapshot;
const STAGE: &str = "sqlite_store_repair";

pub(crate) fn run(
    config: &StoreBackendConfig,
    capacity: StoreCapacityBudget,
    preflight: &StoreOpenPreflight,
    governed: &bm_core::budget::GovernedStateRuntimeBudget,
    validate: impl Fn(&StoreSnapshot, StoreCapacityBudget) -> Result<()>,
) -> Result<SqliteRepairOutcome> {
    let path = config
        .data_path
        .as_ref()
        .ok_or_else(|| Error::config_code(STAGE, "missing_store_path"))?;
    let lease = maintenance::Lease::exclusive(path, config.lock_timeout)?;
    compact::recover(&lease, path, config, preflight)?;
    let identity =
        sqlite_file_identity(path)?.ok_or_else(|| Error::config_code(STAGE, "missing_store"))?;
    validate_sqlite_sidecar_absence(path)?;
    validate_store_format(&checked_header(path, &identity)?)?;
    let db = metered_vfs::open(
        &identity.canonical_path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    db.busy_timeout(config.lock_timeout)
        .map_err(|e| Error::storage(STAGE, e))?;
    disk_capacity::configure_write_connection(&db)?;
    let mut tx =
        disk_capacity::WriteFence::new(&db)?.begin(|e| map_sqlite_storage_error(STAGE, e))?;
    require_sqlite_file_identity(path, &identity)?;
    let before = verify::inspect(&tx, config, capacity, governed, &validate)?;
    let counters = before
        .findings
        .iter()
        .any(|f| f.stage == "sqlite_root_counts");
    let indexes = before.findings.iter().any(|f| f.derived_index);
    // Authority failures may accompany a damaged derived lane. Only a proved
    // post-image may survive COMMIT; unknown roots or incomplete checks are
    // never candidates for repair.
    if !before.physical_complete
        || !before.logical_complete
        || before.omitted_findings != 0
        || (!counters && !indexes)
        || before.findings.iter().any(|f| {
            !f.derived_index
                && f.stage != "sqlite_root_counts"
                && !(indexes
                    && f.stage == "conversation_transcript_query_closure"
                    && f.row_id.is_none())
        })
    {
        return Ok(SqliteRepairOutcome {
            repaired: false,
            verification: before,
        });
    }
    tx.reserve(|bytes, unit| preflight.sqlite_growth_budget(bytes, unit))?;
    store_root::advance(&tx)?;
    if counters {
        let checked = |n| i64::try_from(n).map_err(|_| Error::config_code(STAGE, "count_overflow"));
        let n = tx
            .execute(
                "UPDATE bm_store_root SET json_rows=?1, blob_rows=?2, blob_bytes=?3, event_rows=?4
             WHERE singleton=1",
                params![
                    checked(before.checked_json)?,
                    checked(before.checked_blobs)?,
                    checked(before.accounted_blob_bytes)?,
                    checked(before.checked_events)?
                ],
            )
            .map_err(|e| map_sqlite_storage_error(STAGE, e))?;
        if n != 1 {
            return Err(Error::config_code(STAGE, "missing_commit_root"));
        }
    }
    if indexes {
        match transcript_index::repair_derived(&tx) {
            Ok(()) => {}
            Err(Error::Config { .. } | Error::InvalidInput { .. }) => {
                return Ok(SqliteRepairOutcome {
                    repaired: false,
                    verification: before,
                });
            }
            Err(error) => return Err(error),
        }
    }
    let after = verify::inspect(&tx, config, capacity, governed, validate)?;
    if !after.is_valid() {
        return Ok(SqliteRepairOutcome {
            repaired: false,
            verification: before,
        });
    }
    tx.commit(|e| map_sqlite_storage_error(STAGE, e))?;
    Ok(SqliteRepairOutcome {
        repaired: true,
        verification: after,
    })
}
