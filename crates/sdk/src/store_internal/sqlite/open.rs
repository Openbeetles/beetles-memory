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
             ORDER BY type, name, tbl_name LIMIT ?1",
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

fn minimum_schema_bytes() -> Result<u64> {
    static SIZE: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    if let Some(bytes) = SIZE.get() {
        return Ok(*bytes);
    }
    let db = Connection::open_in_memory().map_err(|e| Error::storage("sqlite_store_schema", e))?;
    store_root::install_schema(&db)?;
    let bytes = db
        .query_row(
            "SELECT page_size * page_count FROM pragma_page_size, pragma_page_count",
            [],
            |row| row.get::<_, i64>(0),
        )
        .map_err(|e| Error::storage("sqlite_store_schema", e))?;
    Ok(*SIZE.get_or_init(|| bytes as u64))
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
        // Reject a provably impossible fresh installation before creating
        // even a lock file. Actual writes still run through WriteFence.
        if matches!(std::fs::symlink_metadata(&path), Err(e) if e.kind()==std::io::ErrorKind::NotFound)
            && matches!(std::fs::symlink_metadata(recovery::sidecar(&path,".bm-lock")), Err(e) if e.kind()==std::io::ErrorKind::NotFound)
        {
            if let Some(room) = open_preflight.sqlite_growth_budget(0, 1)? {
                if room < minimum_schema_bytes()? {
                    return Err(Error::config_code(
                        crate::store_internal::error::STORE_MEDIUM_CAPACITY_STAGE,
                        "insufficient_space_for_schema",
                    ));
                }
            }
        }
        let lease = maintenance::Lease::mount(&path, config, open_preflight)?;
        Self::open_leased(
            config,
            capacity,
            admission_authority,
            open_preflight,
            path,
            lease,
            false,
        )
    }

    pub(super) fn open_leased(
        config: &StoreBackendConfig,
        capacity: StoreCapacityBudget,
        admission_authority: StoreAdmissionAuthority,
        open_preflight: &StoreOpenPreflight,
        path: PathBuf,
        lease: maintenance::Lease,
        existing_only: bool,
    ) -> Result<(Self, StoreSchemaManifest)> {
        if capacity != open_preflight.capacity() {
            return Err(Error::config_code(
                "sqlite_store_open",
                "admission_capacity_changed",
            ));
        }
        let existing = admission::ExistingDatabase::inspect(&path)?;
        if existing_only && existing.is_none() {
            return Err(Error::config_code(maintenance::STAGE, "missing_store"));
        }
        let mut fresh_placeholder = if let Some(files) = &existing {
            validate_store_format(&checked_header(&path, &files.main)?)?;
            None
        } else {
            Some(FreshSqlitePlaceholder::create(&path)?)
        };
        let expected_identity = existing
            .as_ref()
            .map(|files| &files.main)
            .or_else(|| {
                fresh_placeholder
                    .as_ref()
                    .map(|placeholder| &placeholder.identity)
            })
            .ok_or_else(|| {
                Error::config(
                    "sqlite_store_open_preflight",
                    "SQLite main database identity is missing after admission",
                )
            })?;

        let result = Self::open_claimed_path(
            config,
            admission_authority,
            open_preflight,
            path,
            expected_identity,
            existing.as_ref(),
            lease,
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
        admission_authority: StoreAdmissionAuthority,
        open_preflight: &StoreOpenPreflight,
        path: PathBuf,
        expected_identity: &SqliteFileIdentity,
        existing: Option<&admission::ExistingDatabase>,
        lease: maintenance::Lease,
    ) -> Result<(Self, StoreSchemaManifest)> {
        let capacity = open_preflight.capacity();
        if existing.is_none() {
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
        let (manifest, root, metadata_bytes, metadata_rows);
        let (mounted_identity, recovered);
        if let Some(files) = existing {
            if let Some(journal) = &files.journal {
                meter.allow_recovery(recovery::gate(
                    expected_identity,
                    journal.clone(),
                    open_preflight.sqlite_recovery_available_bytes()?,
                    capacity.snapshot_max_bytes,
                ))?;
            }
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Deferred)
                .map_err(|e| Error::storage("sqlite_store_open", e))?;
            let snapshot = files.read_snapshot(&path, &tx, &meter)?;
            mounted_identity = snapshot.main;
            recovered = snapshot.recovered_bytes;
            disk_capacity::configure_write_connection(&tx)?;
            (manifest, root, metadata_bytes, metadata_rows) =
                inspect_mounted_root(&tx, config.profile)?;
            if files.journal.is_some() {
                let check: String = tx
                    .query_row("PRAGMA main.quick_check(1)", [], |r| r.get(0))
                    .map_err(|e| Error::storage("sqlite_store_recovery_check", e))?;
                if check != "ok" {
                    return Err(Error::config_code(
                        "sqlite_store_recovery_check",
                        "physical_integrity_check_failed",
                    ));
                }
            }
            require_sqlite_file_identity(&path, &mounted_identity)?;
            tx.rollback()
                .map_err(|e| Error::storage("sqlite_store_open", e))?;
        } else {
            disk_capacity::configure_write_connection(&connection)?;
            recovered = 0;
            mounted_identity = expected_identity.clone();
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
            created: existing.is_none(),
            physical_store_id: root.id,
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
                connection: atomic_turn_batch::StoreConnection::mounted(connection),
                soul_certificate:
                    crate::store_internal::subject_soul::StoreOpenClosureCertificate::sqlite(
                        soul_scope::OwnerProof::new(mounted_identity, root.id, lease),
                        root.generation,
                    ),
                open_observation,
            },
            manifest,
        ))
    }
}
