//! The pager decides whether to replay a journal. Both mounting and capacity
//! sampling fence the first read of the committed database in one snapshot.
use super::*;

pub(super) struct ExistingDatabase {
    pub(super) main: SqliteFileIdentity,
    pub(super) journal: Option<SqliteFileIdentity>,
}

pub(super) struct CommittedSnapshot {
    pages: u32,
    pub(super) main: SqliteFileIdentity,
    pub(super) recovered_bytes: u64,
}

impl ExistingDatabase {
    pub(super) fn inspect(path: &Path) -> Result<Option<Self>> {
        let journal = recovery::journal(path)?;
        match sqlite_file_identity(path)? {
            Some(main) if journal.as_ref().is_some_and(|j| main.same_file_object(j)) => {
                Err(Error::config_code(
                    "sqlite_store_recovery_required",
                    "unproven_rollback_journal",
                ))
            }
            Some(main) => Ok(Some(Self { main, journal })),
            None if journal.is_none() => Ok(None),
            None => Err(Error::config_code(
                "sqlite_store_recovery_required",
                "orphan_rollback_journal",
            )),
        }
    }

    /// The caller holds an explicit read transaction through the consumers of
    /// this snapshot. A read-only sampler never arms the VFS for hot replay.
    pub(super) fn read_snapshot(
        &self,
        path: &Path,
        db: &Connection,
        meter: &metered_vfs::Meter,
    ) -> Result<CommittedSnapshot> {
        if self.journal.is_some() && physical_header::has_reserved_lock(db)? {
            return Err(recovery::busy());
        }
        let pages = db.pragma_query_value(Some("main"), "page_count", |row| row.get::<_, u32>(0));
        let observation = meter.end_recovery()?;
        let pages = pages.map_err(|error| match (&self.journal, error.sqlite_error_code()) {
            (Some(_), Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked)) => {
                recovery::busy()
            }
            (Some(_), _) => Error::storage("sqlite_store_recovery_required", error),
            (None, _) => Error::storage("sqlite_store_open", error),
        })?;
        let main = sqlite_file_identity(path)?.ok_or_else(|| {
            Error::config_code("sqlite_store_open_preflight", "missing_main_file")
        })?;
        if !main.same_file_object(&self.main)
            || (observation.recovered_bytes == 0 && main != self.main)
        {
            return Err(Error::config_code(
                "sqlite_store_open_preflight",
                "main_file_replaced",
            ));
        }
        if let Some(current) = recovery::journal(path)? {
            // A live writer's RESERVED lock can make the pager skip its probe.
            // A zero-length file is also invisible to the native xAccess.
            if physical_header::has_reserved_lock(db)? {
                return Err(recovery::busy());
            }
            if self.journal.as_ref() != Some(&current)
                || (current.length != 0 && observation.cold.as_ref() != Some(&current))
                || observation.recovered_bytes != 0
            {
                return Err(Error::config_code(
                    "sqlite_store_recovery_required",
                    "unproven_rollback_journal",
                ));
            }
        }
        Ok(CommittedSnapshot {
            pages,
            main,
            recovered_bytes: observation.recovered_bytes,
        })
    }
}

pub(in crate::store_internal) struct Sample {
    _connection: Connection,
    _lease: maintenance::Lease,
}

pub(in crate::store_internal) fn committed_page_sample(
    path: &Path,
) -> Result<(u64, Option<Sample>)> {
    // No SQLite object is opened for an absent path. A racing creation
    // only consumes space relative to the zero baseline.
    if matches!(std::fs::symlink_metadata(path), Err(e) if e.kind()==std::io::ErrorKind::NotFound) {
        return Ok((0, None));
    }
    let lease = maintenance::Lease::shared(path, std::time::Duration::ZERO)?;
    let Some(files) = ExistingDatabase::inspect(path)? else {
        return Ok((0, None));
    };
    let header = checked_header(path, &files.main)?;
    if files.journal.is_some() {
        validate_store_format(&header)?;
    }
    let connection = metered_vfs::open(
        &files.main.canonical_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    let meter = metered_vfs::Meter::for_connection(&connection)?;
    connection
        .execute_batch("BEGIN DEFERRED")
        .map_err(|e| Error::storage("sqlite_store_open", e))?;
    let snapshot = files.read_snapshot(path, &connection, &meter)?;
    let size: u32 = connection
        .pragma_query_value(Some("main"), "page_size", |row| row.get(0))
        .map_err(|e| Error::storage("sqlite_store_open", e))?;
    Ok((
        u64::from(snapshot.pages) * u64::from(size),
        Some(Sample {
            _connection: connection,
            _lease: lease,
        }),
    ))
}
