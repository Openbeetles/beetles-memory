//! Check provisional journals against the unchanged main pages. Once SQLite
//! has EXCLUSIVE, authenticate a hot journal against the permanent commit root
//! before the pager replays its single segment.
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
    super::path::sqlite_journal_identity(&sidecar(path, "-journal"))
}

pub(super) fn require_journal_identity(expected: &SqliteFileIdentity) -> Result<()> {
    if super::path::sqlite_journal_identity(&expected.canonical_path)?.as_ref() != Some(expected) {
        return Err(Error::config_code(
            "sqlite_store_open_preflight",
            "journal_path_changed",
        ));
    }
    Ok(())
}

pub(super) fn gate(
    main: &SqliteFileIdentity,
    journal: SqliteFileIdentity,
    available: u64,
    working_bytes: usize,
) -> Gate {
    Gate {
        main: main.clone(),
        journal,
        available,
        working_bytes,
    }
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

struct JournalLayout {
    nonce: u32,
    original_pages: u32,
    sector: u64,
    page: u32,
}

impl JournalLayout {
    fn from_headers(main: &[u8; 100], journal: &[u8; 28]) -> Result<Self> {
        validate_store_format(main)?;
        let encoded = u16::from_be_bytes([main[16], main[17]]);
        let main_page = if encoded == 1 {
            65536
        } else {
            u32::from(encoded)
        };
        let page = be32(journal, 24);
        let sector = be32(journal, 20);
        let original_pages = be32(journal, 16);
        if &main[..16] != b"SQLite format 3\0"
            || main[18..20] != [1, 1]
            || page != main_page
            || !page.is_power_of_two()
            || !(512..=65536).contains(&page)
            || !sector.is_power_of_two()
            || !(512..=65536).contains(&sector)
            || !(3..u32::MAX).contains(&original_pages)
        {
            return Err(problem());
        }
        Ok(Self {
            nonce: be32(journal, 12),
            original_pages,
            sector: u64::from(sector),
            page,
        })
    }

    fn record_bytes(&self) -> u64 {
        u64::from(self.page) + 8
    }

    fn valid_page_number(&self, number: u32) -> bool {
        number > 0 && number <= self.original_pages && number != 0x4000_0000 / self.page + 1
    }

    fn checksum(&self, payload: &[u8]) -> u32 {
        let mut sum = self.nonce;
        let mut i = payload.len();
        while i > 200 {
            i -= 200;
            sum = sum.wrapping_add(u32::from(payload[i]));
        }
        sum
    }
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
    let columns = record.get(header..)?.strip_prefix(name)?;
    let (version, identity) = columns.split_first()?;
    if u32::from(*version) != STORE_SCHEMA_VERSION {
        return None;
    }
    identity.get(..16)?.try_into().ok()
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
    require_journal_identity(&gate.journal)?;
    if file_size(main)? != gate.main.length || file_size(journal)? != gate.journal.length {
        return Err(problem());
    }
    let mut signature = [0; 100];
    read(main, &mut signature, 0)?;
    let mut header = [0; 28];
    read(journal, &mut header, 0)?;
    if &header[..8] != MAGIC {
        return Err(problem());
    }
    let layout = JournalLayout::from_headers(&signature, &header)?;
    let count = be32(&header, 8);
    let page = layout.page;
    if count == 0 || count > layout.original_pages {
        return Err(problem());
    }
    let original_size = u64::from(layout.original_pages) * u64::from(page);
    let end = layout.sector + u64::from(count) * layout.record_bytes();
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
        let offset = layout.sector + u64::from(record) * layout.record_bytes();
        read(journal, &mut data, offset)?;
        let pgno = be32(&data, 0);
        if !layout.valid_page_number(pgno) {
            return Err(problem());
        }
        let payload = &data[4..4 + page as usize];
        if layout.checksum(payload) != be32(&data, 4 + page as usize) {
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

unsafe fn file_size(file: *mut ffi::sqlite3_file) -> Result<u64> {
    let size = file
        .as_ref()
        .and_then(|f| f.pMethods.as_ref())
        .and_then(|m| m.xFileSize)
        .ok_or_else(problem)?;
    let mut length = 0;
    let rc = size(file, &mut length);
    if rc != ffi::SQLITE_OK {
        return Err(Error::storage(STAGE, ffi::Error::new(rc)));
    }
    u64::try_from(length).map_err(|_| problem())
}

/// The caller keeps both native handles open and the main file locked.
/// A hot signature is only a candidate for the EXCLUSIVE replay gate.
pub(super) unsafe fn probe_journal(
    main: *mut ffi::sqlite3_file,
    journal: *mut ffi::sqlite3_file,
    expected_length: u64,
) -> Result<bool> {
    let length = file_size(journal)?;
    // The Unix VFS reports a one-byte file as empty. Only an actually empty
    // journal may bypass the header and before-image checks.
    if length != expected_length {
        return Err(problem());
    }
    if length == 0 {
        return Ok(true);
    }
    let mut header = [0; 28];
    if length < header.len() as u64 {
        return Err(problem());
    }
    read(journal, &mut header, 0)?;
    if &header[..8] == MAGIC {
        return Ok(false);
    }
    // writeJournalHdr reserves the first twelve bytes for syncJournal. Once
    // the pager activates this segment it can start writing the main file.
    if header[..12] != [0; 12] {
        return Err(problem());
    }
    let mut signature = [0; 100];
    read(main, &mut signature, 0)?;
    let layout = JournalLayout::from_headers(&signature, &header)?;
    if file_size(main)? != u64::from(layout.page) * u64::from(layout.original_pages)
        || be32(&signature, 28) != layout.original_pages
        || signature[24..28] != signature[92..96]
        || length > layout.sector + layout.record_bytes() * u64::from(layout.original_pages)
    {
        return Err(problem());
    }

    // Both buffers depend only on the validated database page size (at most
    // 64 KiB), regardless of journal length or the number of records.
    let page = layout.page as usize;
    let mut record = vec![0; page + 8];
    let mut current = vec![0; page];
    let mut offset = 0;
    let header_end = length.min(layout.sector);
    while offset < header_end {
        // SQLite repeats the same zero-padded header chunk when its sector
        // is larger than a page. Check even an interrupted final chunk.
        let n = (header_end - offset).min(u64::from(layout.page)) as usize;
        read(journal, &mut record[..n], offset)?;
        let prefix = n.min(header.len());
        if record[..prefix] != header[..prefix] || record[prefix..n].iter().any(|&b| b != 0) {
            return Err(problem());
        }
        offset += n as u64;
    }
    while offset < length {
        // The pager writes the page number, before-image and checksum in
        // three calls. A crash may leave just a prefix of the final record.
        let n = (length - offset).min(layout.record_bytes()) as usize;
        if n < 4 {
            return Err(problem());
        }
        read(journal, &mut record[..n], offset)?;
        let pgno = be32(&record, 0);
        if !layout.valid_page_number(pgno) {
            return Err(problem());
        }
        let payload_bytes = (n - 4).min(page);
        let payload = &record[4..4 + payload_bytes];
        if !payload.is_empty() {
            let page_offset = u64::from(pgno - 1) * u64::from(layout.page);
            read(main, &mut current[..payload_bytes], page_offset)?;
            if *payload != current[..payload_bytes] {
                return Err(problem());
            }
        }
        let trailer = &record[4 + payload_bytes..n];
        if !trailer.is_empty()
            && *trailer != layout.checksum(payload).to_be_bytes()[..trailer.len()]
        {
            return Err(problem());
        }
        offset += n as u64;
    }
    Ok(true)
}
