use super::*;

pub(super) const SQLITE_SCHEMA_DDL: &str = r#"
    CREATE TABLE bm_schema (
        schema_id TEXT PRIMARY KEY,
        schema_version INTEGER NOT NULL,
        physical_store_id BLOB NOT NULL CHECK(length(physical_store_id)=16),
        manifest_json TEXT NOT NULL
    );
    CREATE TABLE bm_snapshot_manifest (
        snapshot_id TEXT PRIMARY KEY,
        manifest_json TEXT NOT NULL
    );
"#;

#[derive(Debug, PartialEq, Eq)]
struct SqliteSchemaEntry {
    kind: String,
    name: String,
    table_name: String,
    sql: Option<String>,
}

#[cfg(test)]
pub(super) fn validate_existing_sqlite_schema_read_only(
    path: &Path,
    config: &StoreBackendConfig,
) -> Result<Option<StoreSchemaManifest>> {
    validate_sqlite_physical_open_preflight(path)?;
    if !path
        .try_exists()
        .map_err(|error| Error::io("sqlite_store_schema", error))?
    {
        return Ok(None);
    }
    let connection = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|error| Error::storage("sqlite_store_schema", error))?;
    validate_existing_sqlite_schema_connection(&connection, Some(config.profile))
}

#[cfg(test)]
fn validate_existing_sqlite_schema_connection(
    connection: &Connection,
    expected_profile: Option<bm_core::feature_gate::ProfileId>,
) -> Result<Option<StoreSchemaManifest>> {
    let manifest = read_store_manifest(connection, expected_profile)?;
    if manifest.is_some() {
        validate_sqlite_schema_inventory(connection)?;
    }
    Ok(manifest)
}

pub(super) fn read_store_manifest(
    connection: &Connection,
    expected_profile: Option<bm_core::feature_gate::ProfileId>,
) -> Result<Option<StoreSchemaManifest>> {
    let schema_table_exists: bool = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'bm_schema')",
            [],
            |row| row.get(0),
        )
        .map_err(|error| Error::storage("sqlite_store_schema", error))?;
    if !schema_table_exists {
        let table_count: usize = connection
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'",
                [],
                |row| row_get_usize(row, 0),
            )
            .map_err(|error| Error::storage("sqlite_store_schema", error))?;
        if table_count == 0 {
            return Ok(None);
        }
        return Err(Error::config(
            "sqlite_store_schema",
            "schema is missing for a non-empty SQLite store",
        ));
    }
    let mut statement = connection
        .prepare(
            "SELECT CASE WHEN octet_length(schema_id)<=128 THEN schema_id END, schema_version, CASE WHEN octet_length(manifest_json)<=4096 THEN manifest_json END FROM bm_schema LIMIT 2",
        )
        .map_err(|error| Error::storage("sqlite_store_schema", error))?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, u32>(1)?,
                row.get::<_, String>(2)?,
            ))
        })
        .map_err(|error| Error::storage("sqlite_store_schema", error))?;
    let mut entries = Vec::new();
    for row in rows {
        entries.push(row.map_err(|error| Error::storage("sqlite_store_schema", error))?);
    }
    if entries.len() != 1 {
        return Err(Error::config(
            "sqlite_store_schema",
            "SQLite store must contain exactly one schema authority row",
        ));
    }
    let (schema_id, schema_version, manifest_json) = entries.pop().expect("checked one row");
    if schema_id != STORE_SCHEMA_ID || schema_version != STORE_SCHEMA_VERSION {
        return Err(Error::config(
            "store_rebuild_required",
            "unsupported SQLite store schema; select a new path to create a store with the current format",
        ));
    }
    let manifest: StoreSchemaManifest = bm_core::compact_runtime::json::from_str(&manifest_json)
        .map_err(|error| Error::config("sqlite_store_schema", error.to_string()))?;
    if schema_id != manifest.schema_id || schema_version != manifest.schema_version {
        return Err(Error::config(
            "sqlite_store_schema",
            "SQLite schema columns do not match the manifest",
        ));
    }
    let profile = match expected_profile {
        Some(profile) => profile,
        None => bm_core::feature_gate::profile_capability_catalog()
            .iter()
            .map(|entry| entry.profile)
            .find(|profile| {
                profile.as_str() == manifest.profile
                    && profile.target() != bm_core::feature_gate::TargetFeature::Esp
            })
            .ok_or_else(|| Error::config("sqlite_store_schema", "invalid SQLite store profile"))?,
    };
    manifest.validate_against(
        crate::StoreBackendKind::Sqlite,
        profile,
        crate::store_internal::config::profile_memory_system_kind(profile),
        "sqlite_store_schema",
    )?;
    Ok(Some(manifest))
}

fn sqlite_schema_inventory(connection: &Connection, limit: i64) -> Result<Vec<SqliteSchemaEntry>> {
    let mut statement = connection
        .prepare(
            "SELECT type, CASE WHEN octet_length(name)<=256 THEN name END,
                    CASE WHEN octet_length(tbl_name)<=256 THEN tbl_name END,
                    CASE WHEN octet_length(sql)<=16384 THEN sql END
             FROM sqlite_schema
             WHERE type IN ('table', 'index', 'trigger', 'view')
             ORDER BY rowid LIMIT ?1",
        )
        .map_err(|error| Error::storage("sqlite_store_open_preflight", error))?;
    let rows = statement
        .query_map([limit], |row| {
            Ok(SqliteSchemaEntry {
                kind: row.get(0)?,
                name: row.get(1)?,
                table_name: row.get(2)?,
                sql: row.get(3)?,
            })
        })
        .map_err(|error| Error::storage("sqlite_store_open_preflight", error))?;
    rows.map(|row| row.map_err(|error| Error::storage("sqlite_store_open_preflight", error)))
        .collect()
}

pub(super) fn validate_sqlite_schema_inventory(connection: &Connection) -> Result<(usize, usize)> {
    static EXPECTED: std::sync::OnceLock<Vec<SqliteSchemaEntry>> = std::sync::OnceLock::new();
    let canonical = if let Some(ddl) = EXPECTED.get() {
        ddl
    } else {
        let db =
            Connection::open_in_memory().map_err(|e| Error::storage("sqlite_store_schema", e))?;
        store_root::install_schema(&db)?;
        let inventory = sqlite_schema_inventory(&db, i64::MAX)?;
        EXPECTED.get_or_init(|| inventory)
    };
    let actual = sqlite_schema_inventory(connection, canonical.len() as i64 + 1)?;
    if actual != *canonical {
        return Err(Error::config_code(
            "sqlite_store_open_preflight",
            "unexpected_schema_inventory",
        ));
    }
    let value_bytes = actual
        .iter()
        .map(|row| {
            row.kind.len()
                + row.name.len()
                + row.table_name.len()
                + row.sql.as_ref().map_or(0, String::len)
        })
        .sum();
    Ok((actual.len(), value_bytes))
}

fn inspect_mounted_root(
    db: &Connection,
    profile: bm_core::feature_gate::ProfileId,
) -> Result<(StoreSchemaManifest, store_root::Root, u64, u64)> {
    let (object_count, inventory_bytes) = validate_sqlite_schema_inventory(db)?;
    let manifest = read_store_manifest(db, Some(profile))?
        .ok_or_else(|| Error::config_code("sqlite_store_schema", "missing_store_manifest"))?;
    let root = store_root::read(db)?;
    let (manifest_bytes, identity): (i64, [u8; 16]) = db
        .query_row(
            "SELECT octet_length(manifest_json),physical_store_id FROM bm_schema",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(|e| Error::storage("sqlite_store_schema", e))?;
    if identity != root.id || !store_root::valid_location(db)? {
        return Err(Error::config_code(
            "sqlite_store_root",
            "invalid_store_root",
        ));
    }
    // Six SQL integer fields and the 16-byte store identity are copied from
    // the root, plus the schema authority id/version and canonical DDL.
    let bytes = inventory_bytes as u64
        + manifest_bytes as u64
        + STORE_SCHEMA_ID.len() as u64
        + 4
        + 32
        + 5 * 8;
    Ok((manifest, root, bytes, object_count as u64 + 2))
}

fn sqlite_cache_misses(db: &Connection) -> Result<u64> {
    let (mut misses, mut ignored) = (0, 0);
    // SAFETY: both output slots outlive this call. The connection is privately owned during mount.
    let rc = unsafe {
        rusqlite::ffi::sqlite3_db_status(
            db.handle(),
            rusqlite::ffi::SQLITE_DBSTATUS_CACHE_MISS,
            &mut misses,
            &mut ignored,
            0,
        )
    };
    if rc != rusqlite::ffi::SQLITE_OK {
        return Err(Error::storage(
            "sqlite_store_open",
            rusqlite::ffi::Error::new(rc),
        ));
    }
    Ok(misses as u64)
}

impl SqliteStoreEngine {
    #[cfg(feature = "nonproduction-replay-harness")]
    pub fn open_with_capacity(
        config: &StoreBackendConfig,
        capacity: StoreCapacityBudget,
    ) -> Result<(Self, StoreSchemaManifest)> {
        let open_preflight = StoreOpenPreflight::for_nonproduction_harness(config, capacity)?;
        Self::open_internal(
            config,
            capacity,
            StoreAdmissionAuthority::new(),
            &open_preflight,
        )
    }

    pub(crate) fn open_with_capacity_and_authority(
        config: &StoreBackendConfig,
        capacity: StoreCapacityBudget,
        admission_authority: StoreAdmissionAuthority,
        open_preflight: &StoreOpenPreflight,
    ) -> Result<(Self, StoreSchemaManifest)> {
        Self::open_internal(config, capacity, admission_authority, open_preflight)
    }

    fn open_internal(
        config: &StoreBackendConfig,
        capacity: StoreCapacityBudget,
        admission_authority: StoreAdmissionAuthority,
        open_preflight: &StoreOpenPreflight,
    ) -> Result<(Self, StoreSchemaManifest)> {
        let path = config
            .data_path
            .clone()
            .ok_or_else(|| Error::config("sqlite_store_open", "sqlite path is required"))?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| Error::io("sqlite_store_open", error))?;
        }
        let rollback_journal = recovery::journal(&path)?;
        let initial_identity = sqlite_file_identity(&path)?;
        if let Some(id) = initial_identity.as_ref() {
            validate_store_format(&checked_header(&path, id)?)?;
        } else if rollback_journal.is_some() {
            return Err(Error::config_code(
                "sqlite_store_recovery_required",
                "orphan_rollback_journal",
            ));
        }
        let existing_store = initial_identity.is_some();
        let mut fresh_placeholder = if existing_store {
            None
        } else {
            Some(FreshSqlitePlaceholder::create(&path)?)
        };
        let expected_identity = initial_identity
            .clone()
            .or_else(|| {
                fresh_placeholder
                    .as_ref()
                    .map(|placeholder| placeholder.identity.clone())
            })
            .ok_or_else(|| {
                Error::config(
                    "sqlite_store_open_preflight",
                    "SQLite main database identity is missing after admission",
                )
            })?;

        let result = Self::open_claimed_path(
            config,
            capacity,
            admission_authority,
            open_preflight,
            path,
            &expected_identity,
            rollback_journal,
            existing_store,
        );
        match result {
            Ok(result) => {
                if let Some(placeholder) = fresh_placeholder.as_mut() {
                    placeholder.disarm();
                }
                Ok(result)
            }
            Err(error) => {
                if let Some(placeholder) = fresh_placeholder.as_mut() {
                    placeholder.cleanup_if_current()?;
                }
                Err(error)
            }
        }
    }

    fn open_claimed_path(
        config: &StoreBackendConfig,
        capacity: StoreCapacityBudget,
        admission_authority: StoreAdmissionAuthority,
        open_preflight: &StoreOpenPreflight,
        path: PathBuf,
        expected_identity: &SqliteFileIdentity,
        rollback_journal: Option<SqliteFileIdentity>,
        existing_store: bool,
    ) -> Result<(Self, StoreSchemaManifest)> {
        if rollback_journal.is_none() {
            validate_sqlite_sidecar_absence(&path)?;
        }
        require_sqlite_file_identity(&path, expected_identity)?;
        let mut connection = metered_vfs::open(
            &expected_identity.canonical_path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        connection
            .busy_timeout(config.lock_timeout)
            .map_err(|e| Error::storage("sqlite_store_open", e))?;
        let meter = metered_vfs::Meter::for_connection(&connection)?;
        let recovery_requested = rollback_journal.is_some();
        if let Some(journal) = rollback_journal {
            if physical_header::has_reserved_lock(&connection)? {
                return Err(recovery::busy());
            }
            meter.allow_recovery(recovery::gate(
                expected_identity,
                journal,
                open_preflight.sqlite_recovery_available_bytes()?,
                capacity.snapshot_max_bytes,
            )?);
        }
        // journal_mode queries the B-tree: native SQLite takes EXCLUSIVE
        // before reopening an abandoned journal for recovery.
        let configured = if recovery_requested {
            connection
                .query_row("PRAGMA main.page_count", [], |r| r.get::<_, i64>(0))
                .map(|_| ())
                .map_err(|e| Error::storage("sqlite_store_recovery_required", e))
        } else {
            Ok(())
        };
        let recovered = meter.end_recovery()?;
        configured?;
        if recovery_requested && recovered == 0 && recovery::journal(&path)?.is_some() {
            return Err(recovery::busy());
        }
        disk_capacity::configure_write_connection(&connection)?;
        let post_recovery_identity = sqlite_file_identity(&path)?
            .ok_or_else(|| Error::config_code("sqlite_store_open", "missing_main_file"))?;
        if !post_recovery_identity.same_file_object(expected_identity) {
            return Err(Error::config_code(
                "sqlite_store_open_preflight",
                "main_file_replaced",
            ));
        }
        let expected_identity = &post_recovery_identity;
        let (manifest, root, metadata_bytes, metadata_rows);
        if existing_store {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Deferred)
                .map_err(|e| Error::storage("sqlite_store_open", e))?;
            validate_existing_sqlite_file_fence(&path, expected_identity)?;
            let inspected = inspect_mounted_root(&tx, config.profile)?;
            (manifest, root, metadata_bytes, metadata_rows) = inspected;
            require_sqlite_file_identity(&path, expected_identity)?;
            tx.rollback()
                .map_err(|e| Error::storage("sqlite_store_open", e))?;
        } else {
            let mut fence = disk_capacity::WriteFence::new(&connection)?;
            fence.reserve(|bytes, unit| open_preflight.sqlite_growth_budget(bytes, unit))?;
            let tx = fence.begin(|e| map_sqlite_storage_error("sqlite_store_schema", e))?;
            require_sqlite_file_identity(&path, expected_identity)?;
            store_root::install_schema(&tx)?;
            store_root::initialize(&tx)?;
            manifest =
                StoreSchemaManifest::new(config.backend, config.profile, current_unix_secs());
            let raw = bm_core::compact_runtime::json::to_string(&manifest)
                .map_err(|e| Error::config("sqlite_store_schema", e.to_string()))?;
            tx.execute(
                "INSERT INTO bm_schema(schema_id,schema_version,physical_store_id,manifest_json) SELECT ?1,?2,store_id,?3 FROM bm_store_root WHERE singleton=1",
                params![STORE_SCHEMA_ID, STORE_SCHEMA_VERSION, raw],
            )
            .map_err(|e| map_sqlite_storage_error("sqlite_store_schema", e))?;
            root = store_root::read(&tx)?;
            tx.commit(|e| map_sqlite_storage_error("sqlite_store_schema", e))?;
            metadata_bytes = 0;
            metadata_rows = 0;
        }
        let pages_read = sqlite_cache_misses(&connection)?;
        let open_observation = crate::store_internal::error::SqliteOpenObservation {
            created: !existing_store,
            commit_generation: root.generation,
            metadata_rows,
            metadata_value_bytes: metadata_bytes,
            database_pages_read: pages_read,
            recovered_journal_bytes: recovered,
        };
        Ok((
            Self {
                capacity,
                admission_authority,
                connection: Mutex::new(connection),
                soul_certificate:
                    crate::store_internal::subject_soul::StoreOpenClosureCertificate::sqlite(
                        soul_scope::OwnerProof::new(expected_identity.clone(), root.id),
                        root.generation,
                    ),
                open_observation,
            },
            manifest,
        ))
    }
}
