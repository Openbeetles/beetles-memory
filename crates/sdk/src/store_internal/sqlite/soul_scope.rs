//! Native ownership indexes let a pristine Soul or relationship lookup check
//! the actual protected records without enumerating other owners at mount.
use super::*;
use crate::store_internal::schema::{
    is_relationship_source_protected_json_namespace, subject_soul_protected_json_namespaces,
};

const SPACE:&str="coalesce(json_extract(value_json,'$.memory_space_id'), json_extract(value_json,'$.identity.memory_space_id'))";
const SUBJECT:&str="coalesce(json_extract(value_json,'$.subject_id'), json_extract(value_json,'$.identity.mounted_subject_id'))";
const SOUL: &str = "json_extract(value_json,'$.soul_id')";
const RELATIONSHIP: &str = "json_extract(value_json,'$.relationship_id')";
struct ScopeSql {
    ddl: String,
    lookup: String,
    spaces: String,
    rows: String,
}

fn statements(relationship: bool) -> &'static ScopeSql {
    static SOUL_SQL: std::sync::OnceLock<ScopeSql> = std::sync::OnceLock::new();
    static REL_SQL: std::sync::OnceLock<ScopeSql> = std::sync::OnceLock::new();
    let slot = if relationship { &REL_SQL } else { &SOUL_SQL };
    slot.get_or_init(|| {
        let names=subject_soul_protected_json_namespaces().filter(|ns|is_relationship_source_protected_json_namespace(ns)==relationship)
            .map(|ns|format!("'{}'",ns.replace('\'',"''"))).collect::<Vec<_>>().join(",");
        let kind=if relationship {"relationship"} else {"soul"};
        let parts:&[&str]=if relationship {&[SPACE,RELATIONSHIP]}else{&[SPACE,SUBJECT,SOUL]};
        let fields=parts.join(",");
        let unknown=parts.iter().map(|expr|format!("typeof({expr})!='text' OR {expr}=''")).collect::<Vec<_>>().join(" OR ");
        let matches=parts.iter().enumerate().map(|(i,expr)|format!("{expr}=?{}",i+1)).collect::<Vec<_>>().join(" AND ");
        let lane=format!("namespace IN ({names})");
        let idx=format!("bm_{kind}_owner");
        let unbound=format!("bm_{kind}_unattributed");
        let ddl=format!("CREATE INDEX {idx} ON bm_kv_rows({fields}) WHERE {lane}; CREATE INDEX {unbound} ON bm_kv_rows(namespace) WHERE {lane} AND ({unknown});");
        let lookup=format!("SELECT NOT EXISTS(SELECT 1 FROM bm_kv_rows INDEXED BY {unbound} WHERE {lane} AND ({unknown})) AND NOT EXISTS(SELECT 1 FROM bm_kv_rows INDEXED BY {idx} WHERE {lane} AND {matches})");
        let spaces=format!("SELECT {SPACE},min(rowid) FROM bm_kv WHERE {lane} GROUP BY {SPACE}");
        let rows=format!("SELECT namespace,key FROM bm_kv WHERE {lane} AND {SPACE}=?1");
        ScopeSql{ddl,lookup,spaces,rows}
    })
}

/// All Soul/relationship links are confined to a memory space. The common
/// authority verifier resolves each declared source, receipt and audit by its
/// exact address on this same transaction.
pub(super) fn verify(
    db: &Connection,
    capacity: StoreCapacityBudget,
    report: &mut super::super::error::SqliteVerificationReport,
) -> Result<bool> {
    let mut complete = true;
    for relationship in [false, true] {
        let mut stmt = db
            .prepare(&statements(relationship).spaces)
            .map_err(maintenance_io)?;
        let mut rows = stmt.query([]).map_err(maintenance_io)?;
        while let Some(row) = rows.next().map_err(maintenance_io)? {
            let row_id: i64 = row.get(1).map_err(maintenance_io)?;
            let scope = row.get_ref(0).map_err(maintenance_io)?;
            let Some(space) = scope.as_str().ok().filter(|value| !value.is_empty()) else {
                let ns: String = db
                    .query_row(
                        "SELECT namespace FROM bm_kv WHERE rowid=?1",
                        [row_id],
                        |r| r.get(0),
                    )
                    .map_err(maintenance_io)?;
                super::verify::finding(
                    report,
                    "store_subject_soul_open_closure",
                    Some(&ns),
                    Some(row_id),
                    false,
                );
                continue;
            };
            // A space present in both partial indexes is visited only once.
            if relationship {
                let mut by_soul = db
                    .prepare_cached(&statements(false).rows)
                    .map_err(maintenance_io)?;
                if by_soul.exists([space]).map_err(maintenance_io)? {
                    continue;
                }
            }
            match verify_space(db, capacity, space) {
                Ok(()) => (),
                Err(e @ (Error::Storage { .. } | Error::Io { .. })) => return Err(e),
                Err(e) => {
                    if e.stage() == super::verify_stream::UNVERIFIED_DOMAIN {
                        complete = false;
                    }
                    // A group witness identifies a safe absolute rowid, not the
                    // content of the otherwise private space identifier.
                    let ns: String = db
                        .query_row(
                            "SELECT namespace FROM bm_kv WHERE rowid=?1",
                            [row_id],
                            |r| r.get(0),
                        )
                        .map_err(maintenance_io)?;
                    super::verify::finding(report, e.stage(), Some(&ns), Some(row_id), false);
                }
            }
        }
    }
    Ok(complete)
}

fn verify_space(db: &Connection, capacity: StoreCapacityBudget, space: &str) -> Result<()> {
    const STAGE: &str = "store_subject_soul_open_closure";
    fn full() -> Error {
        Error::config_code(
            super::verify_stream::UNVERIFIED_DOMAIN,
            "soul_space_exceeds_working_set",
        )
    }
    let mut available_bytes = capacity.snapshot_max_bytes;
    let mut available_rows = capacity.kv_max_entries;
    let mut read = |ns: &str, key: &str| -> Result<Option<Value>> {
        available_rows = available_rows.checked_sub(1).ok_or_else(full)?;
        available_bytes = available_bytes
            .checked_sub(ns.len() + key.len())
            .ok_or_else(full)?;
        let value = cell::json_with_size(db, ns, key, available_bytes, STAGE, full)?;
        Ok(value.map(|(n, v)| {
            available_bytes -= n;
            v
        }))
    };
    let mut protected = BTreeMap::new();
    for relationship in [false, true] {
        let mut stmt = db
            .prepare(&statements(relationship).rows)
            .map_err(maintenance_io)?;
        let mut rows = stmt.query([space]).map_err(maintenance_io)?;
        while let Some(row) = rows.next().map_err(maintenance_io)? {
            let ns: String = row.get(0).map_err(maintenance_io)?;
            let key: String = row.get(1).map_err(maintenance_io)?;
            let value = read(&ns, &key)?
                .ok_or_else(|| Error::config_code(STAGE, "missing_protected_row"))?;
            protected.insert((ns, key), value);
        }
    }
    super::super::subject_soul::verify_protected_authorities(protected, capacity, full, read)?;
    Ok(())
}

fn maintenance_io(error: rusqlite::Error) -> Error {
    Error::storage("sqlite_store_verify", error)
}

pub(super) fn install(db: &Connection) -> Result<()> {
    for relationship in [false, true] {
        db.execute_batch(&statements(relationship).ddl)
            .map_err(|e| map_sqlite_storage_error("sqlite_store_schema", e))?;
    }
    Ok(())
}

#[derive(Clone, Debug)]
pub(crate) struct OwnerProof {
    file: SqliteFileIdentity,
    pub(crate) id: [u8; 16],
    reader: std::sync::Arc<Mutex<Option<Connection>>>,
    _lease: maintenance::Lease,
}
impl OwnerProof {
    pub(super) fn new(file: SqliteFileIdentity, id: [u8; 16], lease: maintenance::Lease) -> Self {
        Self {
            file,
            id,
            reader: Default::default(),
            _lease: lease,
        }
    }
    pub(crate) fn proves_absence(&self, space: &str, subject: Option<&str>, object: &str) -> bool {
        self.lookup(space, subject, object).unwrap_or(false)
    }
    fn lookup(&self, space: &str, subject: Option<&str>, object: &str) -> Result<bool> {
        let mut reader = self
            .reader
            .lock()
            .map_err(|_| Error::config_code("sqlite_soul_owner", "reader_unavailable"))?;
        if reader.is_none() {
            let path = &self.file.canonical_path;
            let identity = sqlite_file_identity(path)?
                .ok_or_else(|| Error::config_code("sqlite_soul_owner", "missing_store"))?;
            if !identity.same_file_object(&self.file) {
                return Ok(false);
            }
            validate_store_format(&checked_header(path, &identity)?)?;
            *reader = Some(
                Connection::open_with_flags(
                    path,
                    OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
                )
                .map_err(|e| Error::storage("sqlite_soul_owner", e))?,
            );
        }
        // Although the caller may already hold an immutable session, multiple
        // SHARED locks can coexist. The dedicated handle keeps its prepared
        // statements and page cache without pinning a snapshot between calls.
        let db = reader.as_mut().expect("opened above");
        let tx = db
            .transaction()
            .map_err(|e| Error::storage("sqlite_soul_owner", e))?;
        if store_root::read(&tx)?.id != self.id {
            return Ok(false);
        }
        let sql = &statements(subject.is_none()).lookup;
        let mut query = tx
            .prepare_cached(sql)
            .map_err(|e| Error::storage("sqlite_soul_owner", e))?;
        let result = match subject {
            Some(s) => query.query_row(params![space, s, object], |r| r.get(0)),
            None => query.query_row(params![space, object], |r| r.get(0)),
        };
        result.map_err(|e| Error::storage("sqlite_soul_owner", e))
    }
}
