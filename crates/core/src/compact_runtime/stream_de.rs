//! Direct streaming UTF-8 JSON slice deserializer (zero `serde_json::Value` DOM allocation).

use serde::de::{
    self, DeserializeOwned, DeserializeSeed, EnumAccess, MapAccess, SeqAccess, VariantAccess,
    Visitor,
};
use std::borrow::Cow;

#[path = "deny_hashes.rs"]
mod deny_hashes;
#[path = "stream_seq_de.rs"]
mod stream_seq_de;

#[inline(never)]
fn de_err(msg: &str) -> serde_json::Error {
    de::Error::custom(msg)
}

pub(crate) struct JsonCursor<'de> {
    pub(crate) src: &'de [u8],
    pub(crate) pos: usize,
}

impl<'de> JsonCursor<'de> {
    #[inline(never)]
    pub(crate) fn skip_ws(&mut self) {
        while self.pos < self.src.len() {
            match self.src[self.pos] {
                b' ' | b'\t' | b'\r' | b'\n' => self.pos += 1,
                _ => break,
            }
        }
    }

    #[inline(never)]
    pub(crate) fn peek(&mut self) -> serde_json::Result<u8> {
        self.skip_ws();
        self.src
            .get(self.pos)
            .copied()
            .ok_or_else(|| de_err("EOF while parsing JSON"))
    }

    #[inline(never)]
    pub(crate) fn expect_byte(&mut self, expected: u8) -> serde_json::Result<()> {
        let b = self.peek()?;
        if b == expected {
            self.pos += 1;
            Ok(())
        } else {
            Err(de_err("unexpected JSON token"))
        }
    }

    #[inline(never)]
    pub(crate) fn consume_ident(&mut self, kw: &[u8]) -> serde_json::Result<()> {
        self.skip_ws();
        let end = self.pos.saturating_add(kw.len());
        if self.src.get(self.pos..end) == Some(kw) {
            self.pos = end;
            Ok(())
        } else {
            Err(de_err("invalid JSON literal"))
        }
    }

    #[inline(never)]
    fn parse_hex4(&mut self) -> serde_json::Result<u16> {
        let end = self.pos.saturating_add(4);
        let slice = self
            .src
            .get(self.pos..end)
            .ok_or_else(|| de_err("EOF in unicode escape"))?;
        let mut acc = 0u16;
        for &b in slice {
            let d = match b {
                b'0'..=b'9' => b - b'0',
                b'a'..=b'f' => b - b'a' + 10,
                b'A'..=b'F' => b - b'A' + 10,
                _ => return Err(de_err("invalid unicode escape")),
            };
            acc = (acc << 4) | (d as u16);
        }
        self.pos = end;
        Ok(acc)
    }

    #[inline(never)]
    pub(crate) fn parse_str(&mut self) -> serde_json::Result<Cow<'de, str>> {
        self.expect_byte(b'"')?;
        let start = self.pos;
        while self.pos < self.src.len() {
            let b = self.src[self.pos];
            if b == b'"' {
                let raw = &self.src[start..self.pos];
                self.pos += 1;
                let s = core::str::from_utf8(raw).map_err(|_| de_err("invalid UTF-8 in JSON"))?;
                return Ok(Cow::Borrowed(s));
            }
            if b == b'\\' {
                return self.parse_escaped_str(start);
            }
            if b < 0x20 {
                return Err(de_err("unescaped control character in JSON string"));
            }
            self.pos += 1;
        }
        Err(de_err("EOF while parsing JSON string"))
    }
}

impl<'de> JsonCursor<'de> {
    #[inline(never)]
    fn parse_escaped_str(&mut self, first_chunk_start: usize) -> serde_json::Result<Cow<'de, str>> {
        let mut out = String::new();
        let mut chunk_start = first_chunk_start;
        while self.pos < self.src.len() {
            let b = self.src[self.pos];
            if b == b'"' {
                if chunk_start < self.pos {
                    let tail = core::str::from_utf8(&self.src[chunk_start..self.pos])
                        .map_err(|_| de_err("invalid UTF-8 in JSON"))?;
                    out.push_str(tail);
                }
                self.pos += 1;
                return Ok(Cow::Owned(out));
            }
            if b == b'\\' {
                if chunk_start < self.pos {
                    let prefix = core::str::from_utf8(&self.src[chunk_start..self.pos])
                        .map_err(|_| de_err("invalid UTF-8 in JSON"))?;
                    out.push_str(prefix);
                }
                self.pos += 1;
                let esc = *self
                    .src
                    .get(self.pos)
                    .ok_or_else(|| de_err("EOF in escape"))?;
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\x08'),
                    b'f' => out.push('\x0c'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let code = self.parse_hex4()?;
                        if (0xD800..=0xDBFF).contains(&code) {
                            if self.src.get(self.pos..self.pos.saturating_add(2)) != Some(b"\\u") {
                                return Err(de_err("unpaired high surrogate"));
                            }
                            self.pos += 2;
                            let low = self.parse_hex4()?;
                            if !(0xDC00..=0xDFFF).contains(&low) {
                                return Err(de_err("invalid low surrogate"));
                            }
                            let scalar =
                                0x1_0000 + (((code as u32 - 0xD800) << 10) | (low as u32 - 0xDC00));
                            let ch = char::from_u32(scalar)
                                .ok_or_else(|| de_err("invalid surrogate scalar"))?;
                            out.push(ch);
                        } else {
                            let ch = char::from_u32(code as u32)
                                .ok_or_else(|| de_err("invalid unicode scalar"))?;
                            out.push(ch);
                        }
                    }
                    _ => return Err(de_err("invalid escape character")),
                }
                chunk_start = self.pos;
                continue;
            }
            if b < 0x20 {
                return Err(de_err("unescaped control character in JSON string"));
            }
            self.pos += 1;
        }
        Err(de_err("EOF while parsing JSON string"))
    }

    #[inline(never)]
    pub(crate) fn scan_number_str(&mut self) -> serde_json::Result<(&'de str, bool, bool)> {
        self.skip_ws();
        let start = self.pos;
        let mut neg = false;
        let mut is_float = false;
        if self.src.get(self.pos) == Some(&b'-') {
            neg = true;
            self.pos += 1;
        }
        let int_start = self.pos;
        match self.src.get(self.pos) {
            Some(b'0') => self.pos += 1,
            Some(b'1'..=b'9') => {
                while matches!(self.src.get(self.pos), Some(b'0'..=b'9')) {
                    self.pos += 1;
                }
            }
            _ => return Err(de_err("expected JSON number")),
        }
        if self.pos == int_start {
            return Err(de_err("expected JSON number"));
        }
        if self.src.get(self.pos) == Some(&b'.') {
            is_float = true;
            self.pos += 1;
            let frac_start = self.pos;
            while matches!(self.src.get(self.pos), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
            if self.pos == frac_start {
                return Err(de_err("invalid fraction in JSON number"));
            }
        }
        if matches!(self.src.get(self.pos), Some(b'e' | b'E')) {
            is_float = true;
            self.pos += 1;
            if matches!(self.src.get(self.pos), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            let exp_start = self.pos;
            while matches!(self.src.get(self.pos), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
            if self.pos == exp_start {
                return Err(de_err("invalid exponent in JSON number"));
            }
        }
        let raw = unsafe { core::str::from_utf8_unchecked(&self.src[start..self.pos]) };
        Ok((raw, neg, is_float))
    }

    #[inline(never)]
    pub(crate) fn parse_u64(&mut self) -> serde_json::Result<u64> {
        let (s, neg, is_float) = self.scan_number_str()?;
        if neg || is_float {
            return Err(de_err("expected unsigned integer"));
        }
        s.parse::<u64>().map_err(|_| de_err("u64 overflow"))
    }

    #[inline(never)]
    pub(crate) fn parse_i64(&mut self) -> serde_json::Result<i64> {
        let (s, _, is_float) = self.scan_number_str()?;
        if is_float {
            return Err(de_err("expected signed integer"));
        }
        s.parse::<i64>().map_err(|_| de_err("i64 overflow"))
    }

    #[inline(never)]
    pub(crate) fn parse_f64(&mut self) -> serde_json::Result<f64> {
        let (s, _, _) = self.scan_number_str()?;
        s.parse::<f64>().map_err(|_| de_err("invalid float"))
    }

    #[inline(never)]
    pub(crate) fn parse_bool(&mut self) -> serde_json::Result<bool> {
        match self.peek()? {
            b't' => {
                self.consume_ident(b"true")?;
                Ok(true)
            }
            b'f' => {
                self.consume_ident(b"false")?;
                Ok(false)
            }
            _ => Err(de_err("expected bool")),
        }
    }

    #[inline(never)]
    pub(crate) fn parse_owned_string(&mut self) -> serde_json::Result<String> {
        Ok(self.parse_str()?.into_owned())
    }

    #[inline(never)]
    pub(crate) fn consume_null_if_present(&mut self) -> serde_json::Result<bool> {
        if self.peek()? == b'n' {
            self.consume_ident(b"null")?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    #[inline(never)]
    pub(crate) fn step_seq_elem(&mut self, first: &mut bool) -> serde_json::Result<bool> {
        if self.peek()? == b']' {
            self.pos += 1;
            return Ok(false);
        }
        if *first {
            *first = false;
        } else {
            self.expect_byte(b',')?;
        }
        Ok(true)
    }

    #[inline(never)]
    pub(crate) fn step_map_key(
        &mut self,
        first: &mut bool,
    ) -> serde_json::Result<Option<Cow<'de, str>>> {
        if self.peek()? == b'}' {
            self.pos += 1;
            return Ok(None);
        }
        if *first {
            *first = false;
        } else {
            self.expect_byte(b',')?;
        }
        let key = self.parse_str()?;
        self.expect_byte(b':')?;
        Ok(Some(key))
    }

    #[inline(never)]
    pub(crate) fn step_enum_open(&mut self) -> serde_json::Result<bool> {
        match self.peek()? {
            b'"' => Ok(true),
            b'{' => {
                self.pos += 1;
                Ok(false)
            }
            _ => Err(de_err("expected string or object for enum")),
        }
    }
}

impl<'de> JsonCursor<'de> {
    #[inline(never)]
    pub(crate) fn skip_value(&mut self) -> serde_json::Result<()> {
        match self.peek()? {
            b'n' => self.consume_ident(b"null"),
            b't' => self.consume_ident(b"true"),
            b'f' => self.consume_ident(b"false"),
            b'"' => self.parse_str().map(|_| ()),
            b'[' => {
                self.pos += 1;
                if self.peek()? == b']' {
                    self.pos += 1;
                    return Ok(());
                }
                loop {
                    self.skip_value()?;
                    match self.peek()? {
                        b',' => self.pos += 1,
                        b']' => {
                            self.pos += 1;
                            return Ok(());
                        }
                        _ => return Err(de_err("expected ',' or ']'")),
                    }
                }
            }
            b'{' => {
                self.pos += 1;
                if self.peek()? == b'}' {
                    self.pos += 1;
                    return Ok(());
                }
                loop {
                    let _ = self.parse_str()?;
                    self.expect_byte(b':')?;
                    self.skip_value()?;
                    match self.peek()? {
                        b',' => self.pos += 1,
                        b'}' => {
                            self.pos += 1;
                            return Ok(());
                        }
                        _ => return Err(de_err("expected ',' or '}'")),
                    }
                }
            }
            b'-' | b'0'..=b'9' => self.scan_number_str().map(|_| ()),
            _ => Err(de_err("invalid JSON value")),
        }
    }
}

pub(crate) struct StreamDeserializer<'de> {
    pub(crate) cursor: JsonCursor<'de>,
}

struct StreamSeqAccess<'a, 'de> {
    de: &'a mut StreamDeserializer<'de>,
    first: bool,
    closed: bool,
}

#[inline(never)]
pub(super) fn deserialize_val_erased<'de, V: DeserializeSeed<'de>>(
    de: &mut StreamDeserializer<'de>,
    seed: V,
) -> serde_json::Result<V::Value> {
    seed.deserialize(de)
}

impl<'a, 'de> SeqAccess<'de> for StreamSeqAccess<'a, 'de> {
    type Error = serde_json::Error;

    #[inline]
    fn next_element_seed<T: DeserializeSeed<'de>>(
        &mut self,
        seed: T,
    ) -> serde_json::Result<Option<T::Value>> {
        if !self.de.cursor.step_seq_elem(&mut self.first)? {
            self.closed = true;
            return Ok(None);
        }
        deserialize_val_erased(&mut *self.de, seed).map(Some)
    }
}

struct StreamMapAccess<'a, 'de> {
    de: &'a mut StreamDeserializer<'de>,
    first: bool,
}

impl<'a, 'de> MapAccess<'de> for StreamMapAccess<'a, 'de> {
    type Error = serde_json::Error;

    #[inline]
    fn next_key_seed<K: DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> serde_json::Result<Option<K::Value>> {
        let Some(key) = self.de.cursor.step_map_key(&mut self.first)? else {
            return Ok(None);
        };
        seed.deserialize(StreamKeyDeserializer(key)).map(Some)
    }

    #[inline]
    fn next_value_seed<V: DeserializeSeed<'de>>(
        &mut self,
        seed: V,
    ) -> serde_json::Result<V::Value> {
        deserialize_val_erased(&mut *self.de, seed)
    }
}

fn is_canonical_json_int_key(s: &str, signed: bool) -> bool {
    let digits = if signed {
        if let Some(rest) = s.strip_prefix('-') {
            if rest == "0" {
                return false;
            }
            rest
        } else {
            s
        }
    } else {
        s
    };
    let bytes = digits.as_bytes();
    !bytes.is_empty()
        && bytes.iter().all(|b| b.is_ascii_digit())
        && (bytes.len() == 1 || bytes[0] != b'0')
}

struct StreamKeyDeserializer<'de>(Cow<'de, str>);

impl<'de> de::Deserializer<'de> for StreamKeyDeserializer<'de> {
    type Error = serde_json::Error;

    #[inline(never)]
    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> serde_json::Result<V::Value> {
        match self.0 {
            Cow::Borrowed(s) => visitor.visit_borrowed_str(s),
            Cow::Owned(s) => visitor.visit_string(s),
        }
    }
    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _: &'static str,
        _: &'static [&'static str],
        visitor: V,
    ) -> serde_json::Result<V::Value> {
        visitor.visit_enum(de::value::StrDeserializer::new(self.0.as_ref()))
    }
    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        visitor: V,
    ) -> serde_json::Result<V::Value> {
        visitor.visit_newtype_struct(self)
    }
    fn deserialize_bool<V: Visitor<'de>>(self, visitor: V) -> serde_json::Result<V::Value> {
        visitor.visit_bool(self.0.parse().map_err(|_| de_err("invalid bool key"))?)
    }
    fn deserialize_i8<V: Visitor<'de>>(self, visitor: V) -> serde_json::Result<V::Value> {
        if !is_canonical_json_int_key(&self.0, true) {
            return Err(de_err("invalid i8 key"));
        }
        visitor.visit_i8(self.0.parse().map_err(|_| de_err("invalid i8 key"))?)
    }
    fn deserialize_i16<V: Visitor<'de>>(self, visitor: V) -> serde_json::Result<V::Value> {
        if !is_canonical_json_int_key(&self.0, true) {
            return Err(de_err("invalid i16 key"));
        }
        visitor.visit_i16(self.0.parse().map_err(|_| de_err("invalid i16 key"))?)
    }
    fn deserialize_i32<V: Visitor<'de>>(self, visitor: V) -> serde_json::Result<V::Value> {
        if !is_canonical_json_int_key(&self.0, true) {
            return Err(de_err("invalid i32 key"));
        }
        visitor.visit_i32(self.0.parse().map_err(|_| de_err("invalid i32 key"))?)
    }
    fn deserialize_i64<V: Visitor<'de>>(self, visitor: V) -> serde_json::Result<V::Value> {
        if !is_canonical_json_int_key(&self.0, true) {
            return Err(de_err("invalid i64 key"));
        }
        visitor.visit_i64(self.0.parse().map_err(|_| de_err("invalid i64 key"))?)
    }
    fn deserialize_i128<V: Visitor<'de>>(self, visitor: V) -> serde_json::Result<V::Value> {
        if !is_canonical_json_int_key(&self.0, true) {
            return Err(de_err("invalid i128 key"));
        }
        visitor.visit_i128(self.0.parse().map_err(|_| de_err("invalid i128 key"))?)
    }
    fn deserialize_u8<V: Visitor<'de>>(self, visitor: V) -> serde_json::Result<V::Value> {
        if !is_canonical_json_int_key(&self.0, false) {
            return Err(de_err("invalid u8 key"));
        }
        visitor.visit_u8(self.0.parse().map_err(|_| de_err("invalid u8 key"))?)
    }
    fn deserialize_u16<V: Visitor<'de>>(self, visitor: V) -> serde_json::Result<V::Value> {
        if !is_canonical_json_int_key(&self.0, false) {
            return Err(de_err("invalid u16 key"));
        }
        visitor.visit_u16(self.0.parse().map_err(|_| de_err("invalid u16 key"))?)
    }
    fn deserialize_u32<V: Visitor<'de>>(self, visitor: V) -> serde_json::Result<V::Value> {
        if !is_canonical_json_int_key(&self.0, false) {
            return Err(de_err("invalid u32 key"));
        }
        visitor.visit_u32(self.0.parse().map_err(|_| de_err("invalid u32 key"))?)
    }
    fn deserialize_u64<V: Visitor<'de>>(self, visitor: V) -> serde_json::Result<V::Value> {
        if !is_canonical_json_int_key(&self.0, false) {
            return Err(de_err("invalid u64 key"));
        }
        visitor.visit_u64(self.0.parse().map_err(|_| de_err("invalid u64 key"))?)
    }
    fn deserialize_u128<V: Visitor<'de>>(self, visitor: V) -> serde_json::Result<V::Value> {
        if !is_canonical_json_int_key(&self.0, false) {
            return Err(de_err("invalid u128 key"));
        }
        visitor.visit_u128(self.0.parse().map_err(|_| de_err("invalid u128 key"))?)
    }
    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> serde_json::Result<V::Value> {
        visitor.visit_some(self)
    }
    serde::forward_to_deserialize_any! {
        f32 f64 char str string bytes byte_buf
        unit unit_struct seq tuple tuple_struct map struct identifier ignored_any
    }
}

struct StreamEnumAccess<'a, 'de> {
    de: &'a mut StreamDeserializer<'de>,
    is_unit_string: bool,
    enum_name: &'static str,
    variants: &'static [&'static str],
}

impl<'a, 'de> EnumAccess<'de> for StreamEnumAccess<'a, 'de> {
    type Error = serde_json::Error;
    type Variant = Self;

    #[inline]
    fn variant_seed<V: DeserializeSeed<'de>>(
        self,
        seed: V,
    ) -> serde_json::Result<(V::Value, Self::Variant)> {
        let variant = self.de.cursor.parse_str()?;
        if !self.is_unit_string {
            self.de.cursor.expect_byte(b':')?;
        }
        let val = seed.deserialize(stream_seq_de::CompactIdxDeserializer(
            stream_seq_de::find_variant_u64(self.variants, variant.as_ref()),
        ))?;
        Ok((val, self))
    }
}

impl<'a, 'de> VariantAccess<'de> for StreamEnumAccess<'a, 'de> {
    type Error = serde_json::Error;

    fn unit_variant(self) -> serde_json::Result<()> {
        if self.is_unit_string {
            Ok(())
        } else {
            self.de.cursor.consume_ident(b"null")?;
            self.de.cursor.expect_byte(b'}')
        }
    }

    fn newtype_variant_seed<T: DeserializeSeed<'de>>(
        self,
        seed: T,
    ) -> serde_json::Result<T::Value> {
        if self.is_unit_string {
            return Err(de_err("expected newtype variant object"));
        }
        let val = deserialize_val_erased(&mut *self.de, seed)?;
        self.de.cursor.expect_byte(b'}')?;
        Ok(val)
    }

    fn tuple_variant<V: Visitor<'de>>(
        self,
        _len: usize,
        visitor: V,
    ) -> serde_json::Result<V::Value> {
        if self.is_unit_string {
            return Err(de_err("expected tuple variant object"));
        }
        let val = de::Deserializer::deserialize_seq(&mut *self.de, visitor)?;
        self.de.cursor.expect_byte(b'}')?;
        Ok(val)
    }

    fn struct_variant<V: Visitor<'de>>(
        self,
        fields: &'static [&'static str],
        visitor: V,
    ) -> serde_json::Result<V::Value> {
        if self.is_unit_string {
            return Err(de_err("expected struct variant object"));
        }
        let access =
            stream_seq_de::scan_struct_object(&mut self.de.cursor, true, self.enum_name, fields)?;
        let val = visitor.visit_seq(access)?;
        self.de.cursor.expect_byte(b'}')?;
        Ok(val)
    }
}

impl<'a, 'de> de::Deserializer<'de> for &'a mut StreamDeserializer<'de> {
    type Error = serde_json::Error;

    #[inline(never)]
    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> serde_json::Result<V::Value> {
        match self.cursor.peek()? {
            b'n' => {
                self.cursor.consume_ident(b"null")?;
                visitor.visit_unit()
            }
            b't' => {
                self.cursor.consume_ident(b"true")?;
                visitor.visit_bool(true)
            }
            b'f' => {
                self.cursor.consume_ident(b"false")?;
                visitor.visit_bool(false)
            }
            b'"' => match self.cursor.parse_str()? {
                Cow::Borrowed(s) => visitor.visit_borrowed_str(s),
                Cow::Owned(s) => visitor.visit_string(s),
            },
            b'[' => {
                self.cursor.pos += 1;
                visitor.visit_seq(StreamSeqAccess {
                    de: self,
                    first: true,
                    closed: false,
                })
            }
            b'{' => {
                self.cursor.pos += 1;
                visitor.visit_map(StreamMapAccess {
                    de: self,
                    first: true,
                })
            }
            b'-' | b'0'..=b'9' => {
                let (s, neg, is_float) = self.cursor.scan_number_str()?;
                if !is_float && !neg {
                    if let Ok(u) = s.parse::<u64>() {
                        return visitor.visit_u64(u);
                    }
                } else if !is_float && neg {
                    if let Ok(i) = s.parse::<i64>() {
                        return visitor.visit_i64(i);
                    }
                }
                visitor.visit_f64(s.parse::<f64>().map_err(|_| de_err("invalid float"))?)
            }
            _ => Err(de_err("unexpected JSON byte")),
        }
    }

    fn deserialize_bool<V: Visitor<'de>>(self, visitor: V) -> serde_json::Result<V::Value> {
        visitor.visit_bool(self.cursor.parse_bool()?)
    }
    fn deserialize_i8<V: Visitor<'de>>(self, v: V) -> serde_json::Result<V::Value> {
        v.visit_i8(i8::try_from(self.cursor.parse_i64()?).map_err(|_| de_err("expected i8"))?)
    }
    fn deserialize_i16<V: Visitor<'de>>(self, v: V) -> serde_json::Result<V::Value> {
        v.visit_i16(i16::try_from(self.cursor.parse_i64()?).map_err(|_| de_err("expected i16"))?)
    }
    fn deserialize_i32<V: Visitor<'de>>(self, v: V) -> serde_json::Result<V::Value> {
        v.visit_i32(i32::try_from(self.cursor.parse_i64()?).map_err(|_| de_err("expected i32"))?)
    }
    fn deserialize_i64<V: Visitor<'de>>(self, v: V) -> serde_json::Result<V::Value> {
        v.visit_i64(self.cursor.parse_i64()?)
    }
    fn deserialize_i128<V: Visitor<'de>>(self, v: V) -> serde_json::Result<V::Value> {
        let (s, _, is_float) = self.cursor.scan_number_str()?;
        if is_float {
            return Err(de_err("expected i128"));
        }
        v.visit_i128(s.parse::<i128>().map_err(|_| de_err("i128 overflow"))?)
    }
    fn deserialize_u8<V: Visitor<'de>>(self, v: V) -> serde_json::Result<V::Value> {
        v.visit_u8(u8::try_from(self.cursor.parse_u64()?).map_err(|_| de_err("expected u8"))?)
    }
    fn deserialize_u16<V: Visitor<'de>>(self, v: V) -> serde_json::Result<V::Value> {
        v.visit_u16(u16::try_from(self.cursor.parse_u64()?).map_err(|_| de_err("expected u16"))?)
    }
    fn deserialize_u32<V: Visitor<'de>>(self, v: V) -> serde_json::Result<V::Value> {
        v.visit_u32(u32::try_from(self.cursor.parse_u64()?).map_err(|_| de_err("expected u32"))?)
    }
    fn deserialize_u64<V: Visitor<'de>>(self, v: V) -> serde_json::Result<V::Value> {
        v.visit_u64(self.cursor.parse_u64()?)
    }
    fn deserialize_u128<V: Visitor<'de>>(self, v: V) -> serde_json::Result<V::Value> {
        let (s, neg, is_float) = self.cursor.scan_number_str()?;
        if neg || is_float {
            return Err(de_err("expected u128"));
        }
        v.visit_u128(s.parse::<u128>().map_err(|_| de_err("u128 overflow"))?)
    }
    fn deserialize_f32<V: Visitor<'de>>(self, v: V) -> serde_json::Result<V::Value> {
        v.visit_f32(self.cursor.parse_f64()? as f32)
    }
    fn deserialize_f64<V: Visitor<'de>>(self, v: V) -> serde_json::Result<V::Value> {
        v.visit_f64(self.cursor.parse_f64()?)
    }
    fn deserialize_char<V: Visitor<'de>>(self, v: V) -> serde_json::Result<V::Value> {
        let s = self.cursor.parse_str()?;
        let mut chars = s.chars();
        match (chars.next(), chars.next()) {
            (Some(ch), None) => v.visit_char(ch),
            _ => Err(de_err("expected single char")),
        }
    }
    #[inline]
    fn deserialize_str<V: Visitor<'de>>(self, v: V) -> serde_json::Result<V::Value> {
        match self.cursor.parse_str()? {
            Cow::Borrowed(s) => v.visit_borrowed_str(s),
            Cow::Owned(s) => v.visit_string(s),
        }
    }
    #[inline]
    fn deserialize_string<V: Visitor<'de>>(self, v: V) -> serde_json::Result<V::Value> {
        v.visit_string(self.cursor.parse_owned_string()?)
    }
    #[inline]
    fn deserialize_identifier<V: Visitor<'de>>(self, v: V) -> serde_json::Result<V::Value> {
        self.deserialize_str(v)
    }
    #[inline]
    fn deserialize_unit<V: Visitor<'de>>(self, v: V) -> serde_json::Result<V::Value> {
        self.cursor.consume_ident(b"null")?;
        v.visit_unit()
    }
    fn deserialize_unit_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        v: V,
    ) -> serde_json::Result<V::Value> {
        self.deserialize_unit(v)
    }
    #[inline]
    fn deserialize_option<V: Visitor<'de>>(self, v: V) -> serde_json::Result<V::Value> {
        if std::ptr::eq(
            self.cursor.src.as_ptr(),
            stream_seq_de::ABSENT_SENTINEL.as_ptr(),
        ) {
            return v.visit_none();
        }
        if self.cursor.consume_null_if_present()? {
            v.visit_none()
        } else {
            v.visit_some(self)
        }
    }
    #[inline]
    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        v: V,
    ) -> serde_json::Result<V::Value> {
        if std::ptr::eq(
            self.cursor.src.as_ptr(),
            stream_seq_de::ABSENT_SENTINEL.as_ptr(),
        ) {
            return Err(de_err("missing field"));
        }
        v.visit_newtype_struct(self)
    }
    #[inline]
    fn deserialize_seq<V: Visitor<'de>>(self, v: V) -> serde_json::Result<V::Value> {
        self.cursor.expect_byte(b'[')?;
        v.visit_seq(StreamSeqAccess {
            de: self,
            first: true,
            closed: false,
        })
    }
    fn deserialize_tuple<V: Visitor<'de>>(self, _: usize, v: V) -> serde_json::Result<V::Value> {
        self.cursor.expect_byte(b'[')?;
        let mut seq = StreamSeqAccess {
            de: &mut *self,
            first: true,
            closed: false,
        };
        let out = v.visit_seq(&mut seq)?;
        let closed = seq.closed;
        if !closed {
            self.cursor.expect_byte(b']')?;
        }
        Ok(out)
    }
    fn deserialize_tuple_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        len: usize,
        v: V,
    ) -> serde_json::Result<V::Value> {
        self.deserialize_tuple(len, v)
    }
    #[inline]
    fn deserialize_map<V: Visitor<'de>>(self, v: V) -> serde_json::Result<V::Value> {
        self.cursor.expect_byte(b'{')?;
        v.visit_map(StreamMapAccess {
            de: self,
            first: true,
        })
    }
    #[inline]
    fn deserialize_struct<V: Visitor<'de>>(
        self,
        name: &'static str,
        fields: &'static [&'static str],
        v: V,
    ) -> serde_json::Result<V::Value> {
        let access = stream_seq_de::scan_struct_object(&mut self.cursor, true, name, fields)?;
        v.visit_seq(access)
    }
    #[inline]
    fn deserialize_enum<V: Visitor<'de>>(
        self,
        name: &'static str,
        variants: &'static [&'static str],
        v: V,
    ) -> serde_json::Result<V::Value> {
        let is_unit_string = self.cursor.step_enum_open()?;
        v.visit_enum(StreamEnumAccess {
            de: self,
            is_unit_string,
            enum_name: name,
            variants,
        })
    }
    #[inline]
    fn deserialize_ignored_any<V: Visitor<'de>>(self, v: V) -> serde_json::Result<V::Value> {
        self.cursor.skip_value()?;
        v.visit_unit()
    }
    serde::forward_to_deserialize_any! { bytes byte_buf }
}

pub(crate) trait TopStreamDeserialize {
    fn deserialize_stream(&mut self, bytes: &[u8]) -> serde_json::Result<()>;
}

impl<T: DeserializeOwned> TopStreamDeserialize for Option<T> {
    fn deserialize_stream(&mut self, bytes: &[u8]) -> serde_json::Result<()> {
        let mut de = StreamDeserializer {
            cursor: JsonCursor { src: bytes, pos: 0 },
        };
        let val = deserialize_val_erased(&mut de, core::marker::PhantomData::<T>)?;
        de.cursor.skip_ws();
        if de.cursor.pos != de.cursor.src.len() {
            return Err(de_err("trailing characters after JSON value"));
        }
        *self = Some(val);
        Ok(())
    }
}

#[inline(never)]
pub(crate) fn from_slice_stream_dyn(
    bytes: &[u8],
    out: &mut dyn TopStreamDeserialize,
) -> serde_json::Result<()> {
    out.deserialize_stream(bytes)
}
