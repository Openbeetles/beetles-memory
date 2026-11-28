//! Zero-DOM streaming struct-as-seq and enum-index deserialization helpers.
//!
//! Uses a thread-local `u32` offset stack so `StreamStructSeqAccess` is a tiny
//! 16-byte handle with a single non-generic `Drop` function across all 800+ structs.

use std::cell::RefCell;

use serde::de::{self, DeserializeSeed, SeqAccess, Visitor};

use super::deny_hashes::DENY_UNKNOWN_HASHES;
use super::{de_err, deserialize_val_erased, JsonCursor, StreamDeserializer};

const ABSENT_OFFSET: u32 = u32::MAX;
pub(super) static ABSENT_SENTINEL: [u8; 1] = [0];

thread_local! {
    static OFFSET_POOL: RefCell<Vec<u32>> = RefCell::new(Vec::with_capacity(256));
}

#[inline(never)]
fn push_offset_frame(len: usize) -> u32 {
    OFFSET_POOL.with(|pool| {
        let mut vec = pool.borrow_mut();
        let cur_len = vec.len();
        vec.resize(cur_len + len, ABSENT_OFFSET);
        cur_len as u32
    })
}

#[inline(never)]
fn release_offset_frame(base: u32) {
    OFFSET_POOL.with(|pool| {
        pool.borrow_mut().truncate(base as usize);
    });
}

#[inline(never)]
fn record_field_offset(
    base: u32,
    idx: usize,
    val_pos: u32,
    turn_ledger_alias: bool,
) -> serde_json::Result<()> {
    OFFSET_POOL.with(|pool| {
        let mut vec = pool.borrow_mut();
        let slots = &mut vec[base as usize..];
        if turn_ledger_alias && (idx == 3 || idx == 4) {
            if slots[3] != ABSENT_OFFSET || slots[4] != ABSENT_OFFSET {
                return Err(de_err("duplicate field"));
            }
        } else if slots[idx] != ABSENT_OFFSET {
            return Err(de_err("duplicate field"));
        }
        slots[idx] = val_pos;
        Ok(())
    })
}

#[inline(never)]
fn read_field_offset(base: u32, idx: usize) -> u32 {
    OFFSET_POOL.with(|pool| pool.borrow()[base as usize + idx])
}

#[inline(never)]
pub(super) fn find_str_index(table: &'static [&'static str], target: &str) -> Option<usize> {
    for (idx, &candidate) in table.iter().enumerate() {
        if candidate == target {
            return Some(idx);
        }
    }
    None
}

#[inline(never)]
pub(super) fn find_variant_u64(variants: &'static [&'static str], target: &str) -> u64 {
    match find_str_index(variants, target) {
        Some(idx) => idx as u64,
        None => u64::MAX,
    }
}

#[inline(never)]
fn is_deny_unknown(name: &'static str) -> bool {
    let mut h = 0x811c_9dc5_u32;
    for &b in name.as_bytes() {
        h ^= b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    DENY_UNKNOWN_HASHES.binary_search(&h).is_ok()
}

pub(super) struct StreamStructSeqAccess<'de> {
    src: &'de [u8],
    base: u32,
    len: u16,
    index: u16,
    turn_ledger_alias: bool,
}

impl Drop for StreamStructSeqAccess<'_> {
    #[inline(never)]
    fn drop(&mut self) {
        release_offset_frame(self.base);
    }
}

#[inline(never)]
pub(super) fn scan_struct_object<'de>(
    cursor: &mut JsonCursor<'de>,
    expect_open_brace: bool,
    name: &'static str,
    fields: &'static [&'static str],
) -> serde_json::Result<StreamStructSeqAccess<'de>> {
    if expect_open_brace {
        cursor.expect_byte(b'{')?;
    }
    let src = cursor.src;
    let turn_ledger_alias = name == "TurnDeliveryLedger";
    let base = push_offset_frame(fields.len());
    let access = StreamStructSeqAccess {
        src,
        base,
        len: fields.len() as u16,
        index: 0,
        turn_ledger_alias,
    };
    let deny_unknown = is_deny_unknown(name);
    let mut first = true;
    loop {
        if cursor.peek()? == b'}' {
            cursor.pos += 1;
            break;
        }
        if first {
            first = false;
        } else {
            cursor.expect_byte(b',')?;
        }
        let key = cursor.parse_str()?;
        cursor.expect_byte(b':')?;
        cursor.skip_ws();
        let val_pos = u32::try_from(cursor.pos).map_err(|_| de_err("JSON input exceeds 4 GiB"))?;
        cursor.skip_value()?;
        if let Some(idx) = find_str_index(fields, key.as_ref()) {
            record_field_offset(base, idx, val_pos, turn_ledger_alias)?;
        } else if deny_unknown {
            return Err(de_err("unknown field"));
        }
    }
    Ok(access)
}

#[inline(never)]
fn step_struct_field_cursor<'de>(
    access: &mut StreamStructSeqAccess<'de>,
) -> Option<(JsonCursor<'de>, bool)> {
    let idx = access.index as usize;
    if idx >= access.len as usize {
        return None;
    }
    let offset = if idx == 3 && access.turn_ledger_alias {
        access.index = 5;
        let primary = read_field_offset(access.base, 3);
        if primary != ABSENT_OFFSET {
            primary
        } else {
            read_field_offset(access.base, 4)
        }
    } else {
        access.index = (idx + 1) as u16;
        read_field_offset(access.base, idx)
    };
    if offset != ABSENT_OFFSET {
        Some((
            JsonCursor {
                src: access.src,
                pos: offset as usize,
            },
            false,
        ))
    } else {
        Some((
            JsonCursor {
                src: &ABSENT_SENTINEL,
                pos: 0,
            },
            true,
        ))
    }
}

impl<'de> SeqAccess<'de> for StreamStructSeqAccess<'de> {
    type Error = serde_json::Error;

    #[inline]
    fn next_element_seed<T: DeserializeSeed<'de>>(
        &mut self,
        seed: T,
    ) -> serde_json::Result<Option<T::Value>> {
        let Some((cursor, is_absent)) = step_struct_field_cursor(self) else {
            return Ok(None);
        };
        let mut sub_de = StreamDeserializer { cursor };
        match deserialize_val_erased(&mut sub_de, seed) {
            Ok(val) => Ok(Some(val)),
            Err(_) if is_absent => Ok(None),
            Err(err) => Err(err),
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct CompactIdxDeserializer(pub(super) u64);

impl<'de> de::Deserializer<'de> for CompactIdxDeserializer {
    type Error = serde_json::Error;

    #[inline(never)]
    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> serde_json::Result<V::Value> {
        visitor.visit_u64(self.0)
    }

    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string
        bytes byte_buf option unit unit_struct newtype_struct seq tuple
        tuple_struct map struct enum identifier ignored_any
    }
}
