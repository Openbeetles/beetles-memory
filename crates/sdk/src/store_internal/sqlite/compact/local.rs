use super::*;
use rusqlite::types::ValueRef;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::time::Instant;

#[path = "permissions.rs"]
mod permissions;

const STAGE: &str = "sqlite_store_compact";
fn io(e: std::io::Error) -> Error {
    Error::io(STAGE, e)
}
fn sql(e: rusqlite::Error) -> Error {
    map_sqlite_storage_error(STAGE, e)
}
fn invalid(code: &'static str) -> Error {
    Error::config_code(STAGE, code)
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Stamp {
    id: [u8; 16],
    generation: u64,
    digest: [u8; 32],
}

struct Image {
    stamp: Stamp,
    pages: u64,
    free: u64,
    bytes: u64,
}

fn hash_bytes(h: &mut Sha256, bytes: &[u8]) {
    h.update((bytes.len() as u64).to_be_bytes());
    h.update(bytes);
}

/// Hash every table after strict DDL validation, including the archive clock,
/// staged publications, native indexes and SQLite's AUTOINCREMENT state.
/// Explicit primary-key order avoids a payload-sized in-memory sort.
fn stamp(db: &Connection) -> Result<Stamp> {
    let root = store_root::read(db)?;
    let mut h = Sha256::new();
    let mut tables = db
        .prepare("SELECT name FROM sqlite_schema WHERE type='table' ORDER BY name")
        .map_err(sql)?;
    let names = tables
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(sql)?;
    for name in names {
        let table = name.map_err(sql)?;
        hash_bytes(&mut h, table.as_bytes());
        let (columns, order) = match table.as_str() {
            "bm_archive_retired" => ("*", "address,generation"),
            "bm_transcript_terms" => ("*", "space,subject,term,document_key,message_row"),
            "bm_term_counts" => ("*", "space,subject,term,born,removed"),
            // The term postings depend on the exact document rowids.
            "bm_kv_rows" | "bm_blob_rows" => ("rowid,*", "rowid"),
            _ => ("*", "rowid"),
        };
        let mut stmt = db
            .prepare(&format!(
                "SELECT {columns} FROM \"{table}\" ORDER BY {order}"
            ))
            .map_err(sql)?;
        let n = stmt.column_count();
        let mut rows = stmt.query([]).map_err(sql)?;
        while let Some(row) = rows.next().map_err(sql)? {
            h.update([1]);
            for i in 0..n {
                match row.get_ref(i).map_err(sql)? {
                    ValueRef::Null => h.update([0]),
                    ValueRef::Integer(v) => {
                        h.update([1]);
                        h.update(v.to_be_bytes())
                    }
                    ValueRef::Real(v) => {
                        h.update([2]);
                        h.update(v.to_be_bytes())
                    }
                    ValueRef::Text(v) => {
                        h.update([3]);
                        hash_bytes(&mut h, v)
                    }
                    ValueRef::Blob(v) => {
                        h.update([4]);
                        hash_bytes(&mut h, v)
                    }
                }
            }
        }
        h.update([0]);
    }
    Ok(Stamp {
        id: root.id,
        generation: root.generation,
        digest: h.finalize().into(),
    })
}

struct Check<'a> {
    config: &'a StoreBackendConfig,
    preflight: &'a StoreOpenPreflight,
}

impl Check<'_> {
    fn read(&self, path: &Path, expected: Option<&Stamp>) -> Result<Image> {
        let file = identity(path)?;
        validate_sqlite_sidecar_absence(path)?;
        validate_store_format(&checked_header(path, &file)?)?;
        let db = metered_vfs::open(
            &file.canonical_path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        db.execute_batch("PRAGMA temp_store=MEMORY; BEGIN")
            .map_err(sql)?;
        self.preflight.verify_compaction_image(&db, self.config)?;
        let stamp = stamp(&db)?;
        if expected.is_some_and(|s| s != &stamp) {
            return Err(invalid("compaction_content_changed"));
        }
        let count = |pragma: &str| {
            db.pragma_query_value(Some("main"), pragma, |row| {
                row.get::<_, u32>(0).map(u64::from)
            })
            .map_err(sql)
        };
        let pages = count("page_count")?;
        let free = count("freelist_count")?;
        if pages.checked_mul(count("page_size")?) != Some(file.length) {
            return Err(invalid("unexpected_file_length"));
        }
        require_sqlite_file_identity(path, &file)?;
        Ok(Image {
            stamp,
            pages,
            free,
            bytes: file.length,
        })
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Ticket {
    source: (u64, u64),
    candidate: Option<(u64, u64)>,
    journal: Option<(u64, u64)>,
    nonce: u64,
    stamp: Stamp,
}

fn identity(path: &Path) -> Result<SqliteFileIdentity> {
    sqlite_file_identity(path)?.ok_or_else(|| invalid("missing_store"))
}
fn object(file: &SqliteFileIdentity) -> (u64, u64) {
    file.object()
}
fn candidate_name(path: &Path, nonce: u64) -> PathBuf {
    path.with_file_name(format!(".bm-compact-{nonce:032x}.tmp"))
}
// This journal belongs exclusively to the disposable candidate. Never
// remove a journal of the authoritative database, hot or otherwise.
fn discard_output(path: &Path, ticket: &Ticket) -> Result<()> {
    let staged = identity(path)?;
    if Some(object(&staged)) != ticket.candidate {
        return Err(invalid("unproven_candidate"));
    }
    permissions::check_file(path, true)?;
    if let Some(journal) = recovery::journal(path)? {
        if Some(object(&journal)) != ticket.journal {
            return Err(invalid("unproven_candidate_journal"));
        }
        permissions::check_file(&journal.canonical_path, true)?;
        require_sqlite_file_identity(&journal.canonical_path, &journal)?;
        fs::remove_file(&journal.canonical_path).map_err(io)?;
    }
    require_sqlite_file_identity(path, &staged)?;
    fs::remove_file(path).map_err(io)?;
    sync_parent(path)
}
fn sync_parent(path: &Path) -> Result<()> {
    File::open(path.parent().ok_or_else(|| invalid("missing_parent"))?)
        .and_then(|dir| dir.sync_all())
        .map_err(io)
}
fn clear(lease: &Lease) -> Result<()> {
    lease
        .0
        .set_len(0)
        .and_then(|_| lease.0.sync_all())
        .map_err(io)
}

fn record(lease: &Lease, ticket: &Ticket) -> Result<()> {
    let mut file = &*lease.0;
    let bytes = serde_json::to_vec(ticket).map_err(|_| invalid("invalid_maintenance_ticket"))?;
    file.seek(SeekFrom::Start(0)).map_err(io)?;
    file.write_all(&bytes)
        .and_then(|_| file.write_all(&Sha256::digest(&bytes)))
        .and_then(|_| file.sync_all())
        .map_err(io)
}

/// Never promote a candidate. The original pathname must still resolve to
/// one of the two exact objects and the verified pre-publication contents.
pub(crate) fn recover(
    lease: &Lease,
    path: &Path,
    config: &StoreBackendConfig,
    preflight: &StoreOpenPreflight,
) -> Result<()> {
    if !lease.pending()? {
        return Ok(());
    }
    let mut f = &*lease.0;
    f.seek(SeekFrom::Start(0)).map_err(io)?;
    let mut bytes = Vec::new();
    f.take(4097).read_to_end(&mut bytes).map_err(io)?;
    if !(33..=4096).contains(&bytes.len()) {
        return Err(invalid("invalid_maintenance_ticket"));
    }
    let (data, check) = bytes.split_at(bytes.len() - 32);
    if &Sha256::digest(data)[..] != check {
        return Err(invalid("invalid_maintenance_ticket"));
    }
    let ticket: Ticket =
        serde_json::from_slice(data).map_err(|_| invalid("invalid_maintenance_ticket"))?;
    let main = identity(path)?;
    permissions::admit(&main.canonical_path, lease)?;
    let candidate = candidate_name(&main.canonical_path, ticket.nonce);
    let old = object(&main) == ticket.source;
    if !old && Some(object(&main)) != ticket.candidate {
        return Err(invalid("unproven_main_identity"));
    }
    let image = Check { config, preflight }.read(path, Some(&ticket.stamp))?;
    if !old && image.free != 0 {
        return Err(invalid("invalid_replaced_store"));
    }
    if let Some(staged) = sqlite_file_identity(&candidate)? {
        if !old || Some(object(&staged)) != ticket.candidate {
            return Err(invalid("unproven_candidate"));
        }
        discard_output(&candidate, &ticket)?;
    } else {
        validate_sqlite_sidecar_absence(&candidate)?;
    }
    sync_parent(&main.canonical_path)?;
    clear(lease)
}

pub(crate) fn run(
    config: &StoreBackendConfig,
    preflight: &StoreOpenPreflight,
    authority: StoreAdmissionAuthority,
    admission: StoreTransactionAdmission,
    memory: u64,
) -> Result<SqliteCompactionReport> {
    let mut rows = 0;
    compact(config, preflight, authority, admission, memory, &mut rows).map_err(|failure| {
        if rows == 0 {
            failure
        } else {
            Error::Other {
                stage: failure.stage(),
                source: Box::new(ReclamationProgress { rows, failure }),
            }
        }
    })
}

fn compact(
    config: &StoreBackendConfig,
    preflight: &StoreOpenPreflight,
    authority: StoreAdmissionAuthority,
    admission: StoreTransactionAdmission,
    memory: u64,
    reclaimed: &mut u64,
) -> Result<SqliteCompactionReport> {
    let start = Instant::now();
    let requested = config
        .data_path
        .as_ref()
        .ok_or_else(|| invalid("missing_store_path"))?;
    let lease = Lease::exclusive(requested, config.lock_timeout)?;
    recover(&lease, requested, config, preflight)?;
    let path = identity(requested)?.canonical_path;
    permissions::admit(&path, &lease)?;
    sync_parent(&path)?;
    let (engine, _) = SqliteStoreEngine::open_leased(
        config,
        preflight.capacity(),
        authority,
        preflight,
        path.clone(),
        lease.clone(),
        true,
    )?;
    let check = Check { config, preflight };
    {
        let db = engine.connection.lock()?;
        preflight.verify_compaction_image(&db, config)?;
    }
    while let Some(n) = engine.reclaim_archive_batch(&admission)? {
        *reclaimed = reclaimed
            .checked_add(n)
            .ok_or_else(|| invalid("reclaim_count_overflow"))?;
    }
    let source = identity(&path)?;
    let before = check.read(&path, None)?;
    let db = engine.connection.lock()?;
    if db
        .query_row("SELECT EXISTS(SELECT 1 FROM bm_archive_retired)", [], |r| {
            r.get::<_, bool>(0)
        })
        .map_err(sql)?
    {
        return Err(invalid("unresolved_archive_retirement"));
    }
    let (available, unit) = crate::store_internal::archive_volume::allowance(&path).map_err(io)?;
    let unit =
        std::num::NonZeroU64::new(unit).ok_or_else(|| invalid("allocation_unit_unavailable"))?;
    let max = available.saturating_sub(unit.get().saturating_mul(2));
    if max < before.bytes.div_ceil(unit.get()).saturating_mul(unit.get()) {
        return Err(Error::config_code(
            crate::store_internal::error::STORE_MEDIUM_CAPACITY_STAGE,
            "insufficient_vacuum_space",
        ));
    }
    let cache_kib = (memory / 4 / 1024).min(2048);
    if cache_kib < 64 {
        return Err(store_budget_error(
            "SQLite maintenance pager budget unavailable",
        ));
    }
    db.pragma_update(Some("main"), "cache_size", -(cache_kib as i64))
        .map_err(sql)?;
    drop(db);
    let nonce = getrandom::u64().map_err(|_| invalid("nonce_unavailable"))?;
    let candidate = candidate_name(&path, nonce);
    // Persist the random name before creation. A crash while the inode
    // is still unknown must preserve that unverified file for inspection.
    let mut ticket = Ticket {
        source: object(&source),
        nonce,
        stamp: before.stamp,
        candidate: None,
        journal: None,
    };
    record(&lease, &ticket)?;
    sync_parent(&path)?;
    #[cfg(test)]
    fault("reserved")?;
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .mode(0o600)
        .create_new(true)
        .open(&candidate)
        .map_err(io)?;
    let stage = path::sqlite_file_identity_from_open_file(&candidate, &file)?;
    // SQLite 3.54.1 also opens a rollback journal for VACUUM INTO.
    // Reserve its identity before any output can become sensitive.
    let journal = recovery::sidecar(&candidate, "-journal");
    ticket.candidate = Some(object(&stage));
    record(&lease, &ticket)?;
    let journal_file = OpenOptions::new()
        .write(true)
        .mode(0o600)
        .create_new(true)
        .open(&journal)
        .map_err(io)?;
    let journal_id = path::sqlite_file_identity_from_open_file(&journal, &journal_file)?;
    drop(journal_file);
    ticket.journal = Some(object(&journal_id));
    let result = (|| {
        permissions::check_file(&candidate, true)?;
        permissions::check_file(&journal, true)?;
        record(&lease, &ticket)?;
        sync_parent(&path)?;
        require_sqlite_file_identity(&candidate, &stage)?;
        require_sqlite_file_identity(&journal, &journal_id)?;
        let db = engine.connection.lock()?;
        let peak = metered_vfs::copy(&db, &stage.canonical_path, max, unit)?;
        drop(db);
        drop(engine);
        let finished = identity(&candidate)?;
        if !finished.same_file_object(&stage) {
            return Err(invalid("candidate_replaced"));
        }
        #[cfg(test)]
        fault("file_sync")?;
        file.sync_all().map_err(io)?;
        drop(file);
        permissions::check_file(&candidate, true)?;
        let after = check.read(&candidate, Some(&ticket.stamp))?;
        if after.free != 0 {
            return Err(invalid("nonempty_freelist"));
        }
        check.read(&path, Some(&ticket.stamp))?;
        require_sqlite_file_identity(requested, &source)?;
        require_sqlite_file_identity(&candidate, &finished)?;
        permissions::admit(&path, &lease)?;
        permissions::check_file(&candidate, true)?;
        validate_sqlite_sidecar_absence(&path)?;
        validate_sqlite_sidecar_absence(&candidate)?;
        #[cfg(test)]
        fault("before_rename")?;
        fs::rename(&candidate, &path).map_err(io)?;
        let verify_publication = || -> Result<()> {
            #[cfg(test)]
            fault("directory_sync")?;
            sync_parent(&path)?;
            #[cfg(test)]
            fault("reopen")?;
            if Some(object(&identity(&path)?)) != ticket.candidate {
                return Err(invalid("unexpected_publication_identity"));
            }
            permissions::check_file(&path, true)?;
            check.read(&path, Some(&ticket.stamp))?;
            clear(&lease)
        };
        verify_publication()
            .map_err(|e| Error::config("sqlite_publication_unconfirmed", e.to_string()))?;
        Ok(SqliteCompactionReport {
            pages_before: before.pages,
            pages_after: after.pages,
            freelist_before: before.free,
            freelist_after: after.free,
            bytes_before: before.bytes,
            bytes_after: after.bytes,
            reclaimed_archive_rows: *reclaimed,
            candidate_peak_allocated_bytes: peak,
            duration_ms: start.elapsed().as_millis().try_into().unwrap_or(u64::MAX),
            verified: true,
        })
    })();
    if result.is_err() && identity(&path).is_ok_and(|main| object(&main) == ticket.source) {
        if let Some(current) = sqlite_file_identity(&candidate)? {
            if !current.same_file_object(&stage) {
                return Err(invalid("candidate_replaced"));
            }
            discard_output(&candidate, &ticket)?;
            clear(&lease)?;
        }
    }
    result
}

#[cfg(test)]
fn fault(stage: &str) -> Result<()> {
    if std::env::var("BM_SQLITE_TEST_CRASH").is_ok_and(|point| point == stage) {
        std::process::exit(74);
    }
    if std::env::var("BM_SQLITE_TEST_FAULT").is_ok_and(|point| point == stage) {
        return Err(invalid("injected_io_fault"));
    }
    Ok(())
}
