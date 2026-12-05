//! Each transaction journals page two, its permanent one-row commit root.
//! Authenticate that before-image and verify SQLite's single journal segment
//! while the native pager already owns EXCLUSIVE, before its first write.
use super::*;
use rusqlite::ffi;
use std::io::ErrorKind;

const STAGE: &str = "sqlite_store_recovery_required";
const MAGIC: &[u8; 8] = b"\xd9\xd5\x05\xf9\x20\xa1\x63\xd7";

#[derive(Debug)]
pub(super) struct Gate {
    main: SqliteFileIdentity,
    journal: SqliteFileIdentity,
    available: u64,
    working_bytes: usize,
}

pub(super) fn sidecar(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    name.into()
}

pub(super) fn journal(path: &Path) -> Result<Option<SqliteFileIdentity>> {
    for suffix in ["-wal", "-shm"] {
        match std::fs::symlink_metadata(sidecar(path, suffix)) {
            Ok(_) => {
                return Err(Error::config_code(
                    "sqlite_store_open_preflight",
                    "unsupported_sqlite_sidecar",
                ))
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(Error::io("sqlite_store_open_preflight", e)),
        }
    }
    let path = sidecar(path, "-journal");
    let meta = match std::fs::symlink_metadata(&path) {
        Ok(m) => m,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(Error::io(STAGE, e)),
    };
    if !meta.is_file() || meta.file_type().is_symlink() {
        return Err(Error::config_code(
            "sqlite_store_open_preflight",
            "unsafe_journal_path",
        ));
    }
    #[cfg(unix)]
    if meta.nlink() != 1 {
        return Err(Error::config_code(STAGE, "multiply_linked_journal"));
    }
    sqlite_file_identity(&path)
}

pub(super) fn gate(
    main: &SqliteFileIdentity,
    journal: SqliteFileIdentity,
    available: u64,
    working_bytes: usize,
) -> Result<Gate> {
    if main.same_file_object(&journal) || journal.length <= 512 {
        return Err(Error::config_code(STAGE, "unproven_rollback_journal"));
    }
    Ok(Gate {
        main: main.clone(),
        journal,
        available,
        working_bytes,
    })
}

fn problem() -> Error {
    Error::config_code(STAGE, "unproven_rollback_journal")
}

pub(super) fn busy() -> Error {
    Error::config_code(
        "sqlite_store_recovery_busy",
        "rollback_journal_has_live_writer",
    )
}
fn be32(v: &[u8], at: usize) -> u32 {
    u32::from_be_bytes(v[at..at + 4].try_into().unwrap())
}

fn varint(bytes: &[u8], index: &mut usize) -> Option<u64> {
    let mut value = 0u64;
    for i in 0..9 {
        let b = *bytes.get(*index)?;
        *index += 1;
        if i == 8 {
            return Some((value << 8) | u64::from(b));
        }
        value = value << 7 | u64::from(b & 0x7f);
        if b & 0x80 == 0 {
            return Some(value);
        }
    }
    None
}
fn single_leaf_record(page: &[u8]) -> Option<&[u8]> {
    if page.first() != Some(&13) || page.get(3..5) != Some(&[0, 1]) {
        return None;
    }
    let mut cursor = usize::from(u16::from_be_bytes(page.get(8..10)?.try_into().ok()?));
    let payload = usize::try_from(varint(page, &mut cursor)?).ok()?;
    if varint(page, &mut cursor)? != 1 {
        return None;
    }
    page.get(cursor..cursor.checked_add(payload)?)
}

fn schema_identity(page: &[u8]) -> Option<[u8; 16]> {
    let record = single_leaf_record(page)?;
    let mut p = 0;
    let header = usize::try_from(varint(record, &mut p)?).ok()?;
    // The permanent schema authority is the first and only row on page three.
    // Its first three columns bind the schema name, format and physical id.
    let name = STORE_SCHEMA_ID.as_bytes();
    if varint(record, &mut p)? != 13 + 2 * name.len() as u64
        || varint(record, &mut p)? != 1
        || varint(record, &mut p)? != 44
    {
        return None;
    }
    if record.get(header..header + name.len())? != name
        || u32::from(*record.get(header + name.len())?) != STORE_SCHEMA_VERSION
    {
        return None;
    }
    let offset = header + name.len() + 1;
    record.get(offset..offset + 16)?.try_into().ok()
}
fn root_identity(page: &[u8]) -> Option<([u8; 16], u64)> {
    let body = single_leaf_record(page)?;
    let mut pos = 0;
    let header_size = usize::try_from(varint(body, &mut pos)?).ok()?;
    if varint(body, &mut pos)? != 0 || varint(body, &mut pos)? != 44 {
        return None;
    }
    let generation_kind = varint(body, &mut pos)?;
    for _ in 0..4 {
        if !matches!(varint(body, &mut pos)?, 1..=6 | 8 | 9) {
            return None;
        }
    }
    if pos != header_size {
        return None;
    }
    let id = body.get(pos..pos + 16)?.try_into().ok()?;
    let width = match generation_kind {
        1..=4 => generation_kind as usize,
        5 => 6,
        6 => 8,
        8 => 0,
        9 => 0,
        _ => return None,
    };
    let data = body.get(pos + 16..pos + 16 + width)?;
    let gen = if generation_kind == 9 {
        1
    } else {
        data.iter().fold(0u64, |n, b| (n << 8) | u64::from(*b))
    };
    (gen > 0 && gen <= i64::MAX as u64).then_some((id, gen))
}

// SAFETY: both native sqlite3_file handles remain open throughout these calls.
// The pager's RW MAIN_JOURNAL open without CREATE occurs under EXCLUSIVE.
pub(super) unsafe fn authenticate(
    gate: &Gate,
    main: *mut ffi::sqlite3_file,
    journal: *mut ffi::sqlite3_file,
    unit: u64,
) -> Result<u64> {
    require_sqlite_file_identity(&gate.main.canonical_path, &gate.main)?;
    require_sqlite_file_identity(&gate.journal.canonical_path, &gate.journal)?;
    let mut signature = [0; 100];
    read(main, &mut signature, 0)?;
    validate_store_format(&signature)?;
    if &signature[..16] != b"SQLite format 3\0" || signature[18..20] != [1, 1] {
        return Err(problem());
    }
    let mut header = [0; 28];
    read(journal, &mut header, 0)?;
    if &header[..8] != MAGIC {
        return Err(problem());
    }
    let count = be32(&header, 8);
    let nonce = be32(&header, 12);
    let original_pages = be32(&header, 16);
    let sector = u64::from(be32(&header, 20));
    let page = be32(&header, 24);
    let encoded = u16::from_be_bytes([signature[16], signature[17]]);
    let actual = if encoded == 1 {
        65536
    } else {
        u32::from(encoded)
    };
    if count == 0
        || count > original_pages
        || !page.is_power_of_two()
        || !(512..=65536).contains(&page)
        || page != actual
        || !sector.is_power_of_two()
        || !(512..=65536).contains(&sector)
        || original_pages < 3
    {
        return Err(problem());
    }
    let original_size = u64::from(original_pages) * u64::from(page);
    let end = sector + u64::from(count) * (u64::from(page) + 8);
    if end != gate.journal.length || original_size > gate.main.length {
        return Err(problem());
    }
    let record_mem = (count as usize)
        .checked_mul(4)
        .and_then(|n| n.checked_add(page as usize + 8))
        .ok_or_else(problem)?;
    if record_mem > gate.working_bytes {
        return Err(Error::config_code(STAGE, "recovery_working_set_exceeded"));
    }
    // Rollback only restores already allocated pages or shrinks the file. A
    // copy-on-write volume can still allocate a new block for each old page.
    let rewrite = u64::from(count)
        .checked_mul(u64::from(page).div_ceil(unit) * unit)
        .ok_or_else(problem)?;
    if rewrite > gate.available {
        return Err(Error::config_code(STAGE, "recovery_reserve_unavailable"));
    }
    // The Store never ATTACHes another database. A super-journal trailer,
    // including one accidentally embedded in the last record, must not cause
    // SQLite to consult or delete another filename.
    let mut tail = [0; 8];
    read(journal, &mut tail, end - 8)?;
    if &tail == MAGIC {
        return Err(problem());
    }
    let mut data = vec![0u8; page as usize + 8];
    read(main, &mut data[..page as usize], u64::from(page))?;
    let (present_id, present_gen) = root_identity(&data[..page as usize]).ok_or_else(problem)?;
    read(main, &mut data[..page as usize], 2 * u64::from(page))?;
    if schema_identity(&data[..page as usize]) != Some(present_id) {
        return Err(problem());
    }
    let mut matched = false;
    let mut page_numbers = Vec::with_capacity(count as usize);
    for record in 0..count {
        let offset = sector + u64::from(record) * (u64::from(page) + 8);
        read(journal, &mut data, offset)?;
        let pgno = be32(&data, 0);
        if pgno == 0 || pgno > original_pages || pgno == 0x4000_0000 / page + 1 {
            return Err(problem());
        }
        let payload = &data[4..4 + page as usize];
        let mut sum = nonce;
        let mut i = page as usize;
        while i > 200 {
            i -= 200;
            sum = sum.wrapping_add(u32::from(payload[i]));
        }
        if sum != be32(&data, 4 + page as usize) {
            return Err(problem());
        }
        if pgno == 2 {
            let (old_id, old_gen) = root_identity(payload).ok_or_else(problem)?;
            if old_id != present_id
                || (old_gen != present_gen && old_gen.checked_add(1) != Some(present_gen))
            {
                return Err(problem());
            }
            matched = true;
        }
        if pgno == 3 && schema_identity(payload) != Some(present_id) {
            return Err(problem());
        }
        if pgno == 1 {
            let h = <&[u8; 100]>::try_from(&payload[..100]).unwrap();
            validate_store_format(h)?;
            if payload[..20] != signature[..20] {
                return Err(problem());
            }
        }
        page_numbers.push(pgno);
    }
    page_numbers.sort_unstable();
    if !matched || page_numbers.windows(2).any(|pair| pair[0] == pair[1]) {
        return Err(problem());
    }
    Ok(end)
}

pub(super) unsafe fn read(file: *mut ffi::sqlite3_file, buf: &mut [u8], offset: u64) -> Result<()> {
    let methods = file
        .as_ref()
        .and_then(|f| f.pMethods.as_ref())
        .and_then(|m| m.xRead)
        .ok_or_else(problem)?;
    let rc = methods(
        file,
        buf.as_mut_ptr().cast(),
        i32::try_from(buf.len()).map_err(|_| problem())?,
        i64::try_from(offset).map_err(|_| problem())?,
    );
    if rc != ffi::SQLITE_OK {
        return Err(Error::storage(STAGE, ffi::Error::new(rc)));
    }
    Ok(())
}

pub(super) unsafe fn check_signature(file: *mut ffi::sqlite3_file) -> Result<()> {
    let mut magic = [0; 8];
    read(file, &mut magic, 0)?;
    if &magic != MAGIC {
        return Err(problem());
    }
    Ok(())
}
