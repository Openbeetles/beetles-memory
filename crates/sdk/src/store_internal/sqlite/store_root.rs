use super::*;

pub(super) const APPLICATION_ID: u32 = u32::from_be_bytes(*b"BMEM");
const STAGE: &str = "sqlite_store_root";
// This is the first table allocated. Its one short row fits on page two even
// with SQLite's minimum page size. Recovery can authenticate this immutable
// identity in the journal's before-image before allowing pager writeback.
pub(super) const TABLE: &str = "CREATE TABLE bm_store_root (
    singleton INTEGER PRIMARY KEY CHECK(singleton=1),
    store_id BLOB NOT NULL CHECK(length(store_id)=16),
    generation INTEGER NOT NULL CHECK(generation>=1),
    json_rows INTEGER NOT NULL CHECK(json_rows>=0),
    blob_rows INTEGER NOT NULL CHECK(blob_rows>=0),
    blob_bytes INTEGER NOT NULL CHECK(blob_bytes>=0),
    event_rows INTEGER NOT NULL CHECK(event_rows>=0)
) STRICT;";
pub(super) fn install_schema(db: &Connection) -> Result<()> {
    let schema_error = |e| map_sqlite_storage_error("sqlite_store_schema", e);
    db.execute_batch(TABLE).map_err(schema_error)?;
    db.execute_batch(SQLITE_SCHEMA_DDL).map_err(schema_error)?;
    super::archive_publication::install_schema(db).map_err(schema_error)?;
    db.execute_batch(transcript_index::DDL)
        .map_err(schema_error)?;
    super::message_index::install(db).map_err(schema_error)?;
    soul_scope::install(db)
}

pub(super) fn initialize(db: &Connection) -> Result<()> {
    db.pragma_update(Some("main"), "application_id", APPLICATION_ID)
        .and_then(|_| db.pragma_update(Some("main"), "user_version", STORE_SCHEMA_VERSION))
        .and_then(|_| {
            db.execute(
                "INSERT INTO bm_store_root VALUES(1,randomblob(16),1,0,0,0,0)",
                [],
            )
        })
        .map_err(|e| map_sqlite_storage_error(STAGE, e))?;
    Ok(())
}

pub(super) fn advance(db: &Connection) -> Result<()> {
    advance_physical(db)?;
    advance_logical(db)
}

pub(super) fn advance_logical(db: &Connection) -> Result<()> {
    if db
        .execute(
            "UPDATE bm_archive_clock SET logical_revision=logical_revision+1,source_revision=source_revision+1 WHERE singleton=1",
            [],
        )
        .map_err(|e| map_sqlite_storage_error(STAGE, e))?
        != 1
    {
        return Err(Error::config_code(STAGE, "missing_publication_clock"));
    }
    Ok(())
}

pub(super) fn advance_physical(db: &Connection) -> Result<()> {
    if db
        .execute(
            "UPDATE bm_store_root SET generation=generation+1 WHERE singleton=1",
            [],
        )
        .map_err(|e| map_sqlite_storage_error(STAGE, e))?
        != 1
    {
        return Err(Error::config_code(STAGE, "missing_commit_root"));
    }
    Ok(())
}

pub(super) fn advance_observation(db: &Connection) -> Result<()> {
    advance_physical(db)?;
    if db
        .execute(
            "UPDATE bm_archive_clock SET source_revision=source_revision+1 WHERE singleton=1",
            [],
        )
        .map_err(|e| map_sqlite_storage_error(STAGE, e))?
        != 1
    {
        return Err(Error::config_code(STAGE, "missing_publication_clock"));
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Root {
    pub(super) id: [u8; 16],
    pub(super) generation: u64,
    pub(super) json_rows: usize,
    pub(super) blob_rows: usize,
    pub(super) blob_bytes: usize,
    pub(super) event_rows: usize,
}

impl Root {
    pub(super) fn usage(&self) -> Result<StoreBackendUsage> {
        Ok(StoreBackendUsage {
            kv_entries: self
                .json_rows
                .checked_add(self.blob_rows)
                .ok_or_else(|| Error::config_code(STAGE, "entry_count_overflow"))?,
            blob_bytes: self.blob_bytes,
            event_count: self.event_rows,
        })
    }
}

pub(super) fn read(db: &Connection) -> Result<Root> {
    db.query_row(
        "SELECT r.store_id,r.generation,r.json_rows,r.blob_rows,r.blob_bytes,r.event_rows
         FROM bm_store_root r, bm_schema s WHERE r.singleton=1 AND r.generation>=1
         AND s.schema_id=?1 AND s.physical_store_id=r.store_id
         AND EXISTS(SELECT 1 FROM bm_archive_clock WHERE singleton=1 AND source_revision BETWEEN logical_revision AND r.generation AND event_high>=0)",
        [STORE_SCHEMA_ID],
        |row| {
            Ok(Root {
                id: row.get(0)?,
                generation: row.get::<_, i64>(1)? as u64,
                json_rows: row_get_usize(row, 2)?,
                blob_rows: row_get_usize(row, 3)?,
                blob_bytes: row_get_usize(row, 4)?,
                event_rows: row_get_usize(row, 5)?,
            })
        },
    )
    .map_err(|e| Error::storage(STAGE, e))
}

pub(super) fn usage(db: &Connection) -> Result<StoreBackendUsage> {
    read(db)?.usage()
}

pub(super) fn valid_location(db: &Connection) -> Result<bool> {
    db.query_row(
        "SELECT (SELECT rootpage FROM sqlite_schema WHERE name='bm_store_root')=2
            AND (SELECT rootpage FROM sqlite_schema WHERE name='bm_schema')=3
            AND NOT EXISTS(SELECT 1 FROM bm_snapshot_manifest LIMIT 1)",
        [],
        |r| r.get(0),
    )
    .map_err(|e| Error::storage(STAGE, e))
}
