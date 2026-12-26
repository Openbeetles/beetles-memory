//! Streaming SHA-256 JSON canonical digest writer (zero `Vec<u8>` buffer, zero tuple monomorphization).

use serde::Serialize;
use sha2::{Digest, Sha256};

#[cfg(not(feature = "target-esp"))]
struct Sha256Writer<'a>(&'a mut Sha256);

#[cfg(not(feature = "target-esp"))]
impl std::io::Write for Sha256Writer<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.update(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

pub trait JsonDigestPart {
    fn feed_json(&self, hasher: &mut Sha256) -> serde_json::Result<()>;
}

#[cfg(not(feature = "target-esp"))]
impl<T: ?Sized + Serialize> JsonDigestPart for T {
    fn feed_json(&self, hasher: &mut Sha256) -> serde_json::Result<()> {
        serde_json::to_writer(Sha256Writer(hasher), self)
    }
}

#[cfg(feature = "target-esp")]
impl<T: ?Sized + Serialize> JsonDigestPart for T {
    fn feed_json(&self, hasher: &mut Sha256) -> serde_json::Result<()> {
        esp_ser::feed_json(self, hasher)
    }
}

#[inline(never)]
pub fn digest_json_parts(parts: &[&dyn JsonDigestPart]) -> serde_json::Result<[u8; 32]> {
    let mut hasher = Sha256::new();
    hasher.update(b"[");
    for (idx, part) in parts.iter().enumerate() {
        if idx > 0 {
            hasher.update(b",");
        }
        part.feed_json(&mut hasher)?;
    }
    hasher.update(b"]");
    Ok(hasher.finalize().into())
}

#[inline(never)]
pub fn digest_json_parts_hex(parts: &[&dyn JsonDigestPart]) -> serde_json::Result<String> {
    let raw = digest_json_parts(parts)?;
    Ok(encode_hex_32(&raw))
}

#[inline(never)]
pub fn digest_json_single(part: &dyn JsonDigestPart) -> serde_json::Result<[u8; 32]> {
    let mut hasher = Sha256::new();
    part.feed_json(&mut hasher)?;
    Ok(hasher.finalize().into())
}

#[inline(never)]
pub fn encode_hex_32(bytes: &[u8; 32]) -> String {
    encode_hex_prefix(bytes, 32)
}

#[inline(never)]
pub fn encode_hex_prefix(bytes: &[u8; 32], byte_len: usize) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let n = byte_len.min(bytes.len());
    let mut out = String::with_capacity(n * 2);
    for &b in &bytes[..n] {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Canonical 128-bit SHA-256 prefix (32 lowercase hex chars) of raw bytes.
///
/// Single source of truth shared by `StorePlatform` content hashing,
/// `StoreEngine` conditional delete before-image hashing, and contract tests.
#[inline(never)]
pub fn sha256_bytes_hex32(bytes: &[u8]) -> String {
    let raw: [u8; 32] = Sha256::digest(bytes).into();
    encode_hex_prefix(&raw, 16)
}

/// Cross-platform (32-bit/64-bit) deterministic SHA-256 framing hasher.
///
/// Never feeds platform-width `usize` directly; all lengths and integer counts are
/// explicitly framed in big-endian fixed-width encodings so 32-bit Xtensa and
/// 64-bit host targets produce bit-identical digests.
pub struct DeterministicSha256(Sha256);

impl Default for DeterministicSha256 {
    fn default() -> Self {
        Self::new()
    }
}

impl DeterministicSha256 {
    pub fn new() -> Self {
        Self(Sha256::new())
    }

    pub fn with_domain(domain: &str) -> Self {
        let mut h = Self::new();
        h.write_str(domain);
        h
    }

    pub fn write_bytes(&mut self, bytes: &[u8]) {
        self.0.update((bytes.len() as u64).to_be_bytes());
        self.0.update(bytes);
    }

    pub fn write_str(&mut self, s: &str) {
        self.write_bytes(s.as_bytes());
    }

    pub fn write_opt_str(&mut self, value: Option<&str>) {
        match value {
            Some(s) => {
                self.0.update([1u8]);
                self.write_str(s);
            }
            None => self.0.update([0u8]),
        }
    }

    pub fn write_bool(&mut self, value: bool) {
        self.0.update([u8::from(value)]);
    }

    pub fn write_opt_bool(&mut self, value: Option<bool>) {
        match value {
            Some(b) => self.0.update([1u8, u8::from(b)]),
            None => self.0.update([0u8]),
        }
    }

    pub fn write_u8(&mut self, value: u8) {
        self.0.update([value]);
    }

    pub fn write_u32(&mut self, value: u32) {
        self.0.update(value.to_be_bytes());
    }

    pub fn write_i32(&mut self, value: i32) {
        self.0.update(value.to_be_bytes());
    }

    pub fn write_u64(&mut self, value: u64) {
        self.0.update(value.to_be_bytes());
    }

    pub fn write_opt_u64(&mut self, value: Option<u64>) {
        match value {
            Some(v) => {
                self.0.update([1u8]);
                self.write_u64(v);
            }
            None => self.0.update([0u8]),
        }
    }

    pub fn write_usize(&mut self, value: usize) {
        self.write_u64(value as u64);
    }

    pub fn write_str_slice(&mut self, values: &[String]) {
        self.write_usize(values.len());
        for value in values {
            self.write_str(value);
        }
    }

    pub fn finish_bytes(self) -> [u8; 32] {
        self.0.finalize().into()
    }

    pub fn finish_u64(self) -> u64 {
        let digest = self.finish_bytes();
        u64::from_be_bytes([
            digest[0], digest[1], digest[2], digest[3], digest[4], digest[5], digest[6], digest[7],
        ])
    }

    pub fn finish_hex32(self) -> String {
        encode_hex_prefix(&self.finish_bytes(), 16)
    }

    pub fn finish_hex64(self) -> String {
        encode_hex_32(&self.finish_bytes())
    }
}

#[cfg(feature = "target-esp")]
mod esp_ser {
    use serde::ser::{
        self, SerializeMap, SerializeSeq, SerializeStruct, SerializeStructVariant, SerializeTuple,
        SerializeTupleStruct, SerializeTupleVariant,
    };
    use serde::Serialize;
    use sha2::{Digest, Sha256};

    pub(super) fn feed_json<T: ?Sized + Serialize>(
        value: &T,
        hasher: &mut Sha256,
    ) -> serde_json::Result<()> {
        value.serialize(Sha256JsonSerializer(hasher))
    }

    #[inline(never)]
    fn err(msg: &str) -> serde_json::Error {
        ser::Error::custom(msg)
    }

    #[inline(never)]
    fn write_str(hasher: &mut Sha256, s: &str) {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        hasher.update(b"\"");
        let bytes = s.as_bytes();
        let mut start = 0usize;
        for (i, &b) in bytes.iter().enumerate() {
            if b >= 0x20 && b != b'"' && b != b'\\' {
                continue;
            }
            if start < i {
                hasher.update(&bytes[start..i]);
            }
            match b {
                b'"' => hasher.update(b"\\\""),
                b'\\' => hasher.update(b"\\\\"),
                b'\x08' => hasher.update(b"\\b"),
                b'\x09' => hasher.update(b"\\t"),
                b'\x0a' => hasher.update(b"\\n"),
                b'\x0c' => hasher.update(b"\\f"),
                b'\x0d' => hasher.update(b"\\r"),
                _ => hasher.update([
                    b'\\',
                    b'u',
                    b'0',
                    b'0',
                    HEX[(b >> 4) as usize],
                    HEX[(b & 0x0f) as usize],
                ]),
            }
            start = i + 1;
        }
        if start < bytes.len() {
            hasher.update(&bytes[start..]);
        }
        hasher.update(b"\"");
    }

    #[inline(never)]
    fn write_u64(hasher: &mut Sha256, mut v: u64) {
        let mut tmp = [0u8; 20];
        let mut pos = tmp.len();
        loop {
            pos -= 1;
            tmp[pos] = b'0' + (v % 10) as u8;
            v /= 10;
            if v == 0 {
                break;
            }
        }
        hasher.update(&tmp[pos..]);
    }

    #[inline(never)]
    fn write_i64(hasher: &mut Sha256, v: i64) {
        if v < 0 {
            hasher.update(b"-");
            write_u64(hasher, v.wrapping_neg() as u64);
        } else {
            write_u64(hasher, v as u64);
        }
    }

    #[inline(never)]
    fn write_f32(hasher: &mut Sha256, v: f32) -> serde_json::Result<()> {
        if v.is_nan() || v.is_infinite() {
            hasher.update(b"null");
            Ok(())
        } else {
            let mut buf = Vec::with_capacity(16);
            serde_json::to_writer(&mut buf, &v)?;
            hasher.update(&buf);
            Ok(())
        }
    }

    #[inline(never)]
    fn write_f64(hasher: &mut Sha256, v: f64) -> serde_json::Result<()> {
        if v.is_nan() || v.is_infinite() {
            hasher.update(b"null");
            Ok(())
        } else {
            let mut buf = Vec::with_capacity(24);
            serde_json::to_writer(&mut buf, &v)?;
            hasher.update(&buf);
            Ok(())
        }
    }

    struct Sha256JsonSerializer<'a>(&'a mut Sha256);

    struct Sha256Compound<'a> {
        hasher: &'a mut Sha256,
        first: bool,
        close: &'static [u8],
    }

    impl<'a> Sha256Compound<'a> {
        #[inline(never)]
        fn step_sep(&mut self) {
            if self.first {
                self.first = false;
            } else {
                self.hasher.update(b",");
            }
        }

        #[inline(never)]
        fn step_key(&mut self, key: &str) {
            self.step_sep();
            write_str(self.hasher, key);
            self.hasher.update(b":");
        }
    }

    impl<'a> SerializeSeq for Sha256Compound<'a> {
        type Ok = ();
        type Error = serde_json::Error;
        fn serialize_element<T: ?Sized + Serialize>(
            &mut self,
            value: &T,
        ) -> serde_json::Result<()> {
            self.step_sep();
            value.serialize(Sha256JsonSerializer(self.hasher))
        }
        fn end(self) -> serde_json::Result<()> {
            self.hasher.update(self.close);
            Ok(())
        }
    }

    impl<'a> SerializeTuple for Sha256Compound<'a> {
        type Ok = ();
        type Error = serde_json::Error;
        fn serialize_element<T: ?Sized + Serialize>(
            &mut self,
            value: &T,
        ) -> serde_json::Result<()> {
            SerializeSeq::serialize_element(self, value)
        }
        fn end(self) -> serde_json::Result<()> {
            SerializeSeq::end(self)
        }
    }

    impl<'a> SerializeTupleStruct for Sha256Compound<'a> {
        type Ok = ();
        type Error = serde_json::Error;
        fn serialize_field<T: ?Sized + Serialize>(&mut self, value: &T) -> serde_json::Result<()> {
            SerializeSeq::serialize_element(self, value)
        }
        fn end(self) -> serde_json::Result<()> {
            SerializeSeq::end(self)
        }
    }

    impl<'a> SerializeTupleVariant for Sha256Compound<'a> {
        type Ok = ();
        type Error = serde_json::Error;
        fn serialize_field<T: ?Sized + Serialize>(&mut self, value: &T) -> serde_json::Result<()> {
            SerializeSeq::serialize_element(self, value)
        }
        fn end(self) -> serde_json::Result<()> {
            SerializeSeq::end(self)
        }
    }

    impl<'a> SerializeMap for Sha256Compound<'a> {
        type Ok = ();
        type Error = serde_json::Error;
        fn serialize_key<T: ?Sized + Serialize>(&mut self, key: &T) -> serde_json::Result<()> {
            self.step_sep();
            key.serialize(Sha256MapKeySerializer(self.hasher))?;
            self.hasher.update(b":");
            Ok(())
        }
        fn serialize_value<T: ?Sized + Serialize>(&mut self, value: &T) -> serde_json::Result<()> {
            value.serialize(Sha256JsonSerializer(self.hasher))
        }
        fn end(self) -> serde_json::Result<()> {
            self.hasher.update(self.close);
            Ok(())
        }
    }

    impl<'a> SerializeStruct for Sha256Compound<'a> {
        type Ok = ();
        type Error = serde_json::Error;
        fn serialize_field<T: ?Sized + Serialize>(
            &mut self,
            key: &'static str,
            value: &T,
        ) -> serde_json::Result<()> {
            self.step_key(key);
            value.serialize(Sha256JsonSerializer(self.hasher))
        }
        fn end(self) -> serde_json::Result<()> {
            self.hasher.update(self.close);
            Ok(())
        }
    }

    impl<'a> SerializeStructVariant for Sha256Compound<'a> {
        type Ok = ();
        type Error = serde_json::Error;
        fn serialize_field<T: ?Sized + Serialize>(
            &mut self,
            key: &'static str,
            value: &T,
        ) -> serde_json::Result<()> {
            SerializeStruct::serialize_field(self, key, value)
        }
        fn end(self) -> serde_json::Result<()> {
            SerializeStruct::end(self)
        }
    }

    struct Sha256MapKeySerializer<'a>(&'a mut Sha256);

    impl<'a> ser::Serializer for Sha256MapKeySerializer<'a> {
        type Ok = ();
        type Error = serde_json::Error;
        type SerializeSeq = ser::Impossible<(), serde_json::Error>;
        type SerializeTuple = ser::Impossible<(), serde_json::Error>;
        type SerializeTupleStruct = ser::Impossible<(), serde_json::Error>;
        type SerializeTupleVariant = ser::Impossible<(), serde_json::Error>;
        type SerializeMap = ser::Impossible<(), serde_json::Error>;
        type SerializeStruct = ser::Impossible<(), serde_json::Error>;
        type SerializeStructVariant = ser::Impossible<(), serde_json::Error>;

        fn serialize_str(self, v: &str) -> serde_json::Result<()> {
            write_str(self.0, v);
            Ok(())
        }
        fn serialize_unit_variant(
            self,
            _: &'static str,
            _: u32,
            variant: &'static str,
        ) -> serde_json::Result<()> {
            write_str(self.0, variant);
            Ok(())
        }
        fn serialize_newtype_struct<T: ?Sized + Serialize>(
            self,
            _: &'static str,
            value: &T,
        ) -> serde_json::Result<()> {
            value.serialize(self)
        }
        fn serialize_u64(self, v: u64) -> serde_json::Result<()> {
            self.0.update(b"\"");
            write_u64(self.0, v);
            self.0.update(b"\"");
            Ok(())
        }
        fn serialize_i64(self, v: i64) -> serde_json::Result<()> {
            self.0.update(b"\"");
            write_i64(self.0, v);
            self.0.update(b"\"");
            Ok(())
        }
        fn serialize_u32(self, v: u32) -> serde_json::Result<()> {
            self.serialize_u64(v as u64)
        }
        fn serialize_u16(self, v: u16) -> serde_json::Result<()> {
            self.serialize_u64(v as u64)
        }
        fn serialize_u8(self, v: u8) -> serde_json::Result<()> {
            self.serialize_u64(v as u64)
        }
        fn serialize_i32(self, v: i32) -> serde_json::Result<()> {
            self.serialize_i64(v as i64)
        }
        fn serialize_i16(self, v: i16) -> serde_json::Result<()> {
            self.serialize_i64(v as i64)
        }
        fn serialize_i8(self, v: i8) -> serde_json::Result<()> {
            self.serialize_i64(v as i64)
        }
        fn serialize_bool(self, v: bool) -> serde_json::Result<()> {
            write_str(self.0, if v { "true" } else { "false" });
            Ok(())
        }
        fn serialize_i128(self, v: i128) -> serde_json::Result<()> {
            self.0.update(b"\"");
            let s = v.to_string();
            self.0.update(s.as_bytes());
            self.0.update(b"\"");
            Ok(())
        }
        fn serialize_u128(self, v: u128) -> serde_json::Result<()> {
            self.0.update(b"\"");
            let s = v.to_string();
            self.0.update(s.as_bytes());
            self.0.update(b"\"");
            Ok(())
        }
        fn serialize_f32(self, _: f32) -> serde_json::Result<()> {
            Err(err("key must be string"))
        }
        fn serialize_f64(self, _: f64) -> serde_json::Result<()> {
            Err(err("key must be string"))
        }
        fn serialize_char(self, v: char) -> serde_json::Result<()> {
            let mut b = [0u8; 4];
            self.serialize_str(v.encode_utf8(&mut b))
        }
        fn serialize_bytes(self, _: &[u8]) -> serde_json::Result<()> {
            Err(err("key must be string"))
        }
        fn serialize_none(self) -> serde_json::Result<()> {
            Err(err("key must be string"))
        }
        fn serialize_some<T: ?Sized + Serialize>(self, v: &T) -> serde_json::Result<()> {
            v.serialize(self)
        }
        fn serialize_unit(self) -> serde_json::Result<()> {
            Err(err("key must be string"))
        }
        fn serialize_unit_struct(self, _: &'static str) -> serde_json::Result<()> {
            Err(err("key must be string"))
        }
        fn serialize_newtype_variant<T: ?Sized + Serialize>(
            self,
            _: &'static str,
            _: u32,
            _: &'static str,
            _: &T,
        ) -> serde_json::Result<()> {
            Err(err("key must be string"))
        }
        fn serialize_seq(self, _: Option<usize>) -> serde_json::Result<Self::SerializeSeq> {
            Err(err("key must be string"))
        }
        fn serialize_tuple(self, _: usize) -> serde_json::Result<Self::SerializeTuple> {
            Err(err("key must be string"))
        }
        fn serialize_tuple_struct(
            self,
            _: &'static str,
            _: usize,
        ) -> serde_json::Result<Self::SerializeTupleStruct> {
            Err(err("key must be string"))
        }
        fn serialize_tuple_variant(
            self,
            _: &'static str,
            _: u32,
            _: &'static str,
            _: usize,
        ) -> serde_json::Result<Self::SerializeTupleVariant> {
            Err(err("key must be string"))
        }
        fn serialize_map(self, _: Option<usize>) -> serde_json::Result<Self::SerializeMap> {
            Err(err("key must be string"))
        }
        fn serialize_struct(
            self,
            _: &'static str,
            _: usize,
        ) -> serde_json::Result<Self::SerializeStruct> {
            Err(err("key must be string"))
        }
        fn serialize_struct_variant(
            self,
            _: &'static str,
            _: u32,
            _: &'static str,
            _: usize,
        ) -> serde_json::Result<Self::SerializeStructVariant> {
            Err(err("key must be string"))
        }
    }

    impl<'a> ser::Serializer for Sha256JsonSerializer<'a> {
        type Ok = ();
        type Error = serde_json::Error;
        type SerializeSeq = Sha256Compound<'a>;
        type SerializeTuple = Sha256Compound<'a>;
        type SerializeTupleStruct = Sha256Compound<'a>;
        type SerializeTupleVariant = Sha256Compound<'a>;
        type SerializeMap = Sha256Compound<'a>;
        type SerializeStruct = Sha256Compound<'a>;
        type SerializeStructVariant = Sha256Compound<'a>;

        fn serialize_bool(self, v: bool) -> serde_json::Result<()> {
            self.0.update(if v { &b"true"[..] } else { &b"false"[..] });
            Ok(())
        }
        fn serialize_i8(self, v: i8) -> serde_json::Result<()> {
            write_i64(self.0, v as i64);
            Ok(())
        }
        fn serialize_i16(self, v: i16) -> serde_json::Result<()> {
            write_i64(self.0, v as i64);
            Ok(())
        }
        fn serialize_i32(self, v: i32) -> serde_json::Result<()> {
            write_i64(self.0, v as i64);
            Ok(())
        }
        fn serialize_i64(self, v: i64) -> serde_json::Result<()> {
            write_i64(self.0, v);
            Ok(())
        }
        fn serialize_i128(self, v: i128) -> serde_json::Result<()> {
            let s = v.to_string();
            self.0.update(s.as_bytes());
            Ok(())
        }
        fn serialize_u8(self, v: u8) -> serde_json::Result<()> {
            write_u64(self.0, v as u64);
            Ok(())
        }
        fn serialize_u16(self, v: u16) -> serde_json::Result<()> {
            write_u64(self.0, v as u64);
            Ok(())
        }
        fn serialize_u32(self, v: u32) -> serde_json::Result<()> {
            write_u64(self.0, v as u64);
            Ok(())
        }
        fn serialize_u64(self, v: u64) -> serde_json::Result<()> {
            write_u64(self.0, v);
            Ok(())
        }
        fn serialize_u128(self, v: u128) -> serde_json::Result<()> {
            let s = v.to_string();
            self.0.update(s.as_bytes());
            Ok(())
        }
        fn serialize_f32(self, v: f32) -> serde_json::Result<()> {
            write_f32(self.0, v)
        }
        fn serialize_f64(self, v: f64) -> serde_json::Result<()> {
            write_f64(self.0, v)
        }
        fn serialize_char(self, v: char) -> serde_json::Result<()> {
            let mut tmp = [0u8; 4];
            write_str(self.0, v.encode_utf8(&mut tmp));
            Ok(())
        }
        fn serialize_str(self, v: &str) -> serde_json::Result<()> {
            write_str(self.0, v);
            Ok(())
        }
        fn serialize_bytes(self, v: &[u8]) -> serde_json::Result<()> {
            self.0.update(b"[");
            for (i, &b) in v.iter().enumerate() {
                if i > 0 {
                    self.0.update(b",");
                }
                write_u64(self.0, b as u64);
            }
            self.0.update(b"]");
            Ok(())
        }
        fn serialize_none(self) -> serde_json::Result<()> {
            self.0.update(b"null");
            Ok(())
        }
        fn serialize_some<T: ?Sized + Serialize>(self, value: &T) -> serde_json::Result<()> {
            value.serialize(self)
        }
        fn serialize_unit(self) -> serde_json::Result<()> {
            self.0.update(b"null");
            Ok(())
        }
        fn serialize_unit_struct(self, _: &'static str) -> serde_json::Result<()> {
            self.serialize_unit()
        }
        fn serialize_unit_variant(
            self,
            _: &'static str,
            _: u32,
            variant: &'static str,
        ) -> serde_json::Result<()> {
            self.serialize_str(variant)
        }
        fn serialize_newtype_struct<T: ?Sized + Serialize>(
            self,
            _: &'static str,
            value: &T,
        ) -> serde_json::Result<()> {
            value.serialize(self)
        }
        fn serialize_newtype_variant<T: ?Sized + Serialize>(
            self,
            _: &'static str,
            _: u32,
            variant: &'static str,
            value: &T,
        ) -> serde_json::Result<()> {
            self.0.update(b"{");
            write_str(self.0, variant);
            self.0.update(b":");
            value.serialize(Sha256JsonSerializer(self.0))?;
            self.0.update(b"}");
            Ok(())
        }
        fn serialize_seq(self, _: Option<usize>) -> serde_json::Result<Self::SerializeSeq> {
            self.0.update(b"[");
            Ok(Sha256Compound {
                hasher: self.0,
                first: true,
                close: b"]",
            })
        }
        fn serialize_tuple(self, len: usize) -> serde_json::Result<Self::SerializeTuple> {
            self.serialize_seq(Some(len))
        }
        fn serialize_tuple_struct(
            self,
            _: &'static str,
            len: usize,
        ) -> serde_json::Result<Self::SerializeTupleStruct> {
            self.serialize_seq(Some(len))
        }
        fn serialize_tuple_variant(
            self,
            _: &'static str,
            _: u32,
            variant: &'static str,
            _: usize,
        ) -> serde_json::Result<Self::SerializeTupleVariant> {
            self.0.update(b"{");
            write_str(self.0, variant);
            self.0.update(b":[");
            Ok(Sha256Compound {
                hasher: self.0,
                first: true,
                close: b"]}",
            })
        }
        fn serialize_map(self, _: Option<usize>) -> serde_json::Result<Self::SerializeMap> {
            self.0.update(b"{");
            Ok(Sha256Compound {
                hasher: self.0,
                first: true,
                close: b"}",
            })
        }
        fn serialize_struct(
            self,
            _: &'static str,
            len: usize,
        ) -> serde_json::Result<Self::SerializeStruct> {
            self.serialize_map(Some(len))
        }
        fn serialize_struct_variant(
            self,
            _: &'static str,
            _: u32,
            variant: &'static str,
            _: usize,
        ) -> serde_json::Result<Self::SerializeStructVariant> {
            self.0.update(b"{");
            write_str(self.0, variant);
            self.0.update(b":{");
            Ok(Sha256Compound {
                hasher: self.0,
                first: true,
                close: b"}}",
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deterministic_sha256_is_framed_and_width_independent() {
        let mut h1 = DeterministicSha256::with_domain("domain_a");
        h1.write_str("ab");
        h1.write_str("c");
        h1.write_usize(42);

        let mut h2 = DeterministicSha256::with_domain("domain_a");
        h2.write_str("ab");
        h2.write_str("c");
        h2.write_u64(42);

        let mut h3 = DeterministicSha256::with_domain("domain_a");
        h3.write_str("a");
        h3.write_str("bc");
        h3.write_u64(42);

        assert_eq!(h1.finish_hex64(), h2.finish_hex64());
        let mut h4 = DeterministicSha256::with_domain("domain_a");
        h4.write_str("ab");
        h4.write_str("c");
        h4.write_usize(42);
        assert_ne!(h4.finish_hex32(), h3.finish_hex32());

        let raw_hex = sha256_bytes_hex32(b"beetle-memory-v36");
        assert_eq!(raw_hex.len(), 32);
        assert!(raw_hex
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
        let expected_full = encode_hex_32(&Sha256::digest(b"beetle-memory-v36").into());
        assert_eq!(raw_hex, expected_full[..32]);
    }
}
