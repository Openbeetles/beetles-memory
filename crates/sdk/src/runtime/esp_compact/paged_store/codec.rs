use bm_core::{Error, Result};
use sha2::{Digest, Sha256};

pub(super) const PAGE: usize = 4096;
pub(super) const MAX_DEPTH: usize = 12;
pub(super) const MAX_WAL: usize = 8192;
pub(super) const PTR: usize = 36;
pub(super) const ROOT_SIZE: usize = 4 + 4 + 32 + 16 + 8 + 4 + PTR + 8 + 8 + 8 + 32;
const ROOT_MAGIC: &[u8; 4] = b"EPR1";
const WAL_MAGIC: &[u8; 4] = b"EPW1";
const COMMIT_MARK: &[u8; 4] = b"EPCM";
pub(super) const LEAF: u8 = 1;
pub(super) const BRANCH: u8 = 2;
pub(super) const VALUE: u8 = 3;

pub(super) fn corrupt(code: &'static str) -> Error {
    Error::config_code("compact_esp_page_store", code)
}
pub(super) fn capacity(code: &'static str) -> Error {
    Error::config_code("store_medium_capacity", code)
}
pub(super) fn digest(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct PageRef {
    pub id: u32,
    pub hash: [u8; 32],
}
impl PageRef {
    pub fn encode(self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.id.to_be_bytes());
        out.extend_from_slice(&self.hash);
    }
    pub fn decode(input: &mut &[u8]) -> Result<Self> {
        let id = read_u32(input)?;
        let hash = take(input, 32)?.try_into().unwrap();
        if id == 0 && hash != [0; 32] {
            return Err(corrupt("invalid_empty_page_ref"));
        }
        Ok(Self { id, hash })
    }
}
fn take<'a>(input: &mut &'a [u8], n: usize) -> Result<&'a [u8]> {
    let (field, rest) = input
        .split_at_checked(n)
        .ok_or_else(|| corrupt("incomplete_page"))?;
    *input = rest;
    Ok(field)
}
pub fn read_u32(input: &mut &[u8]) -> Result<u32> {
    Ok(u32::from_be_bytes(take(input, 4)?.try_into().unwrap()))
}
fn read_u64(input: &mut &[u8]) -> Result<u64> {
    Ok(u64::from_be_bytes(take(input, 8)?.try_into().unwrap()))
}
fn read_u16(input: &mut &[u8]) -> Result<u16> {
    Ok(u16::from_be_bytes(take(input, 2)?.try_into().unwrap()))
}
fn checksum(bytes: &mut Vec<u8>) {
    let hash = digest(bytes);
    bytes.extend_from_slice(&hash);
}
fn checked(bytes: &[u8]) -> Result<&[u8]> {
    let end = bytes
        .len()
        .checked_sub(32)
        .ok_or_else(|| corrupt("incomplete_checksum"))?;
    let (body, hash) = bytes.split_at(end);
    if digest(body).as_slice() != hash {
        return Err(corrupt("page_checksum_mismatch"));
    }
    Ok(body)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Root {
    pub binding: [u8; 32],
    pub incarnation: [u8; 16],
    pub generation: u64,
    pub next: u32,
    pub tree: PageRef,
    pub event_first: u64,
    pub event_next: u64,
    pub live_bytes: u64,
}
impl Default for Root {
    fn default() -> Self {
        Self {
            binding: [0; 32],
            incarnation: [0; 16],
            generation: 0,
            next: 1,
            tree: PageRef::default(),
            event_first: 0,
            event_next: 0,
            live_bytes: 0,
        }
    }
}
impl Root {
    pub fn encode(self) -> Vec<u8> {
        let mut out = Vec::with_capacity(ROOT_SIZE);
        out.extend_from_slice(ROOT_MAGIC);
        out.extend_from_slice(&crate::store_internal::manifest::STORE_SCHEMA_VERSION.to_be_bytes());
        out.extend_from_slice(&self.binding);
        out.extend_from_slice(&self.incarnation);
        out.extend_from_slice(&self.generation.to_be_bytes());
        out.extend_from_slice(&self.next.to_be_bytes());
        self.tree.encode(&mut out);
        out.extend_from_slice(&self.event_first.to_be_bytes());
        out.extend_from_slice(&self.event_next.to_be_bytes());
        out.extend_from_slice(&self.live_bytes.to_be_bytes());
        checksum(&mut out);
        out
    }
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut input = checked(bytes)?;
        if take(&mut input, 4)? != ROOT_MAGIC
            || read_u32(&mut input)? != crate::store_internal::manifest::STORE_SCHEMA_VERSION
        {
            return Err(corrupt("unsupported_page_root"));
        }
        let root = Self {
            binding: take(&mut input, 32)?.try_into().unwrap(),
            incarnation: take(&mut input, 16)?.try_into().unwrap(),
            generation: read_u64(&mut input)?,
            next: read_u32(&mut input)?,
            tree: PageRef::decode(&mut input)?,
            event_first: read_u64(&mut input)?,
            event_next: read_u64(&mut input)?,
            live_bytes: read_u64(&mut input)?,
        };
        if !input.is_empty()
            || root.next == 0
            || root.tree.id >= root.next
            || root.event_first > root.event_next
        {
            return Err(corrupt("invalid_page_root"));
        }
        Ok(root)
    }
}

#[derive(Debug)]
pub(super) struct Entry {
    pub key: Vec<u8>,
    pub page: PageRef,
}
#[derive(Debug)]
pub(super) struct Node {
    pub branch: bool,
    pub entries: Vec<Entry>,
}
impl Node {
    pub fn empty() -> Self {
        Self {
            branch: false,
            entries: Vec::new(),
        }
    }
    pub fn encoded_len(&self) -> usize {
        3 + self
            .entries
            .iter()
            .map(|e| 2 + e.key.len() + PTR)
            .sum::<usize>()
    }
    pub fn encode(&self) -> Result<Vec<u8>> {
        let len = self.encoded_len();
        if self.entries.is_empty() || len > PAGE {
            return Err(capacity("index_node_exceeds_page"));
        }
        let mut out = Vec::with_capacity(len);
        out.push(if self.branch { BRANCH } else { LEAF });
        out.extend_from_slice(&(self.entries.len() as u16).to_be_bytes());
        for entry in &self.entries {
            out.extend_from_slice(&(entry.key.len() as u16).to_be_bytes());
            out.extend_from_slice(&entry.key);
            entry.page.encode(&mut out);
        }
        Ok(out)
    }
    pub fn decode(mut input: &[u8]) -> Result<Self> {
        let kind = take(&mut input, 1)?[0];
        let count = usize::from(read_u16(&mut input)?);
        if !matches!(kind, LEAF | BRANCH) || count == 0 || count > PAGE / (PTR + 2) {
            return Err(corrupt("invalid_index_node"));
        }
        let mut entries = Vec::with_capacity(count);
        for _ in 0..count {
            let len = usize::from(read_u16(&mut input)?);
            let key = take(&mut input, len)?.to_vec();
            let page = PageRef::decode(&mut input)?;
            if key.is_empty()
                || page.id == 0
                || entries.last().is_some_and(|prev: &Entry| prev.key >= key)
            {
                return Err(corrupt("invalid_index_entry"));
            }
            entries.push(Entry { key, page });
        }
        if !input.is_empty() {
            return Err(corrupt("trailing_index_data"));
        }
        Ok(Self {
            branch: kind == BRANCH,
            entries,
        })
    }
}

pub(super) fn value_page(remaining: usize, next: PageRef, bytes: &[u8]) -> Result<Vec<u8>> {
    let len = u32::try_from(remaining).map_err(|_| capacity("record_too_large"))?;
    let mut out = Vec::with_capacity(5 + PTR + bytes.len());
    out.push(VALUE);
    out.extend_from_slice(&len.to_be_bytes());
    next.encode(&mut out);
    out.extend_from_slice(bytes);
    Ok(out)
}
pub(super) fn value_parts(mut input: &[u8]) -> Result<(usize, PageRef, &[u8])> {
    if take(&mut input, 1)?[0] != VALUE {
        return Err(corrupt("invalid_value_page"));
    }
    let remaining = read_u32(&mut input)? as usize;
    let next = PageRef::decode(&mut input)?;
    if remaining < input.len()
        || (remaining == input.len()) != (next.id == 0)
        || (input.is_empty() && remaining != 0)
    {
        return Err(corrupt("invalid_value_fragment"));
    }
    Ok((remaining, next, input))
}

pub(super) struct Wal {
    pub before: Root,
    pub after: Root,
    pub retired: Vec<u32>,
}
impl Wal {
    pub fn encode(&self) -> Result<Vec<u8>> {
        let original = self.before.encode();
        let committed = self.after.encode();
        let len = 8 + 2 * original.len() + 4 + self.retired.len() * 4 + 32 + 8;
        if len > MAX_WAL {
            return Err(capacity("transaction_journal_too_large"));
        }
        let mut out = Vec::with_capacity(len);
        out.extend_from_slice(WAL_MAGIC);
        out.extend_from_slice(&(len as u32).to_be_bytes());
        out.extend(original);
        out.extend(committed);
        out.extend_from_slice(&(self.retired.len() as u32).to_be_bytes());
        for id in &self.retired {
            out.extend_from_slice(&id.to_be_bytes());
        }
        checksum(&mut out);
        out.extend_from_slice(COMMIT_MARK);
        out.extend_from_slice(&(len as u32).to_be_bytes());
        Ok(out)
    }
    pub fn decode(bytes: &[u8]) -> Result<Option<Self>> {
        if bytes.len() < 8 {
            let n = bytes.len().min(4);
            if bytes[..n] != WAL_MAGIC[..n] {
                return Err(corrupt("invalid_partial_journal_magic"));
            }
            return Ok(None);
        }
        let mut input = bytes;
        if take(&mut input, 4)? != WAL_MAGIC {
            return Err(corrupt("invalid_journal_magic"));
        }
        let expected = read_u32(&mut input)? as usize;
        if !(8 + 2 * ROOT_SIZE + 4 + 32 + 8..=MAX_WAL).contains(&expected) {
            return Err(corrupt("invalid_journal_length"));
        }
        if bytes.len() < expected {
            if bytes[bytes.len() - 8..].starts_with(COMMIT_MARK) {
                return Err(corrupt("sealed_journal_length_mismatch"));
            }
            return Ok(None);
        }
        if bytes.len() != expected {
            return Err(corrupt("trailing_journal_data"));
        }
        let (body, trailer) = bytes.split_at(expected - 8);
        if &trailer[..4] != COMMIT_MARK || trailer[4..] != (expected as u32).to_be_bytes() {
            return Err(corrupt("invalid_journal_commit_marker"));
        }
        let mut input = &checked(body)?[8..];
        let before = Root::decode(take(&mut input, ROOT_SIZE)?)?;
        let after = Root::decode(take(&mut input, ROOT_SIZE)?)?;
        if before.binding != after.binding
            || before.incarnation != after.incarnation
            || before.generation.checked_add(1) != Some(after.generation)
            || after.next < before.next
        {
            return Err(corrupt("journal_generation_mismatch"));
        }
        let n = read_u32(&mut input)? as usize;
        if n.checked_mul(4) != Some(input.len()) {
            return Err(corrupt("invalid_retirement_list"));
        }
        let mut retired = Vec::with_capacity(n);
        while !input.is_empty() {
            let id = read_u32(&mut input)?;
            if id == 0 || id >= after.next {
                return Err(corrupt("invalid_retired_page"));
            }
            retired.push(id);
        }
        Ok(Some(Self {
            before,
            after,
            retired,
        }))
    }
}
