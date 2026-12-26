//! Compact ESP JSON serializer/deserializer bridge (compiled only under `target-esp`).

use super::stream_de::{from_slice_stream_dyn, TopStreamDeserialize};
use serde::de::{self, DeserializeOwned};
use serde::ser::{
    self, SerializeMap, SerializeSeq, SerializeStruct, SerializeStructVariant, SerializeTuple,
    SerializeTupleStruct, SerializeTupleVariant,
};
use serde::Serialize;
use serde_json::Value;

#[inline(never)]
pub fn value_to_vec(value: &Value) -> serde_json::Result<Vec<u8>> {
    to_vec(value)
}

#[inline(never)]
pub fn value_from_slice(bytes: &[u8]) -> serde_json::Result<Value> {
    from_slice(bytes)
}

#[inline(never)]
fn ser_err(msg: &str) -> serde_json::Error {
    ser::Error::custom(msg)
}

#[inline(never)]
fn push_escaped_str(buf: &mut Vec<u8>, s: &str) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    buf.push(b'"');
    let bytes = s.as_bytes();
    let mut start = 0usize;
    for (i, &b) in bytes.iter().enumerate() {
        if b >= 0x20 && b != b'"' && b != b'\\' {
            continue;
        }
        if start < i {
            buf.extend_from_slice(&bytes[start..i]);
        }
        match b {
            b'"' => buf.extend_from_slice(b"\\\""),
            b'\\' => buf.extend_from_slice(b"\\\\"),
            b'\x08' => buf.extend_from_slice(b"\\b"),
            b'\x09' => buf.extend_from_slice(b"\\t"),
            b'\x0a' => buf.extend_from_slice(b"\\n"),
            b'\x0c' => buf.extend_from_slice(b"\\f"),
            b'\x0d' => buf.extend_from_slice(b"\\r"),
            _ => buf.extend_from_slice(&[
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
        buf.extend_from_slice(&bytes[start..]);
    }
    buf.push(b'"');
}

#[inline(never)]
fn push_u64(buf: &mut Vec<u8>, mut v: u64) {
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
    buf.extend_from_slice(&tmp[pos..]);
}

#[inline(never)]
fn push_i64(buf: &mut Vec<u8>, v: i64) {
    if v < 0 {
        buf.push(b'-');
        push_u64(buf, v.wrapping_neg() as u64);
    } else {
        push_u64(buf, v as u64);
    }
}

#[inline(never)]
fn push_u128(buf: &mut Vec<u8>, mut v: u128) {
    let mut tmp = [0u8; 40];
    let mut pos = tmp.len();
    loop {
        pos -= 1;
        tmp[pos] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    buf.extend_from_slice(&tmp[pos..]);
}

#[inline(never)]
fn push_i128(buf: &mut Vec<u8>, v: i128) {
    if v < 0 {
        buf.push(b'-');
        push_u128(buf, v.wrapping_neg() as u128);
    } else {
        push_u128(buf, v as u128);
    }
}

#[inline(never)]
fn push_f64(buf: &mut Vec<u8>, v: f64) -> serde_json::Result<()> {
    if v.is_nan() || v.is_infinite() {
        buf.extend_from_slice(b"null");
        Ok(())
    } else {
        serde_json::to_writer(buf, &v)
    }
}

#[inline(never)]
fn push_seq_sep(buf: &mut Vec<u8>, first: &mut bool) {
    if *first {
        *first = false;
    } else {
        buf.push(b',');
    }
}

#[inline(never)]
fn push_field_key(buf: &mut Vec<u8>, first: &mut bool, key: &str) {
    push_seq_sep(buf, first);
    push_escaped_str(buf, key);
    buf.push(b':');
}

trait TopSerialize {
    fn serialize_top(&self, buf: &mut Vec<u8>) -> serde_json::Result<()>;
}

impl<T: ?Sized + Serialize> TopSerialize for T {
    fn serialize_top(&self, buf: &mut Vec<u8>) -> serde_json::Result<()> {
        serialize_into_vec(buf, self)
    }
}

#[inline(never)]
fn to_vec_dyn(value: &dyn TopSerialize) -> serde_json::Result<Vec<u8>> {
    let mut buf = Vec::with_capacity(128);
    value.serialize_top(&mut buf)?;
    Ok(buf)
}

#[inline(never)]
fn to_string_dyn(value: &dyn TopSerialize) -> serde_json::Result<String> {
    let bytes = to_vec_dyn(value)?;
    Ok(String::from_utf8(bytes).expect("CompactVecSerializer always emits valid UTF-8"))
}

#[inline(never)]
fn to_value_dyn(value: &dyn TopSerialize) -> serde_json::Result<Value> {
    let bytes = to_vec_dyn(value)?;
    value_from_slice(&bytes)
}

#[inline(never)]
fn to_vec_pretty_dyn(value: &dyn TopSerialize) -> serde_json::Result<Vec<u8>> {
    let dom = to_value_dyn(value)?;
    serde_json::to_vec_pretty(&dom)
}

#[inline(never)]
fn to_string_pretty_dyn(value: &dyn TopSerialize) -> serde_json::Result<String> {
    let bytes = to_vec_pretty_dyn(value)?;
    Ok(String::from_utf8(bytes).expect("serde_json::to_vec_pretty always emits valid UTF-8"))
}

#[inline(never)]
fn serialize_into_vec<T: ?Sized + Serialize>(
    buf: &mut Vec<u8>,
    value: &T,
) -> serde_json::Result<()> {
    value.serialize(CompactVecSerializer(buf))
}

pub fn to_vec<T: Serialize + ?Sized>(value: &T) -> serde_json::Result<Vec<u8>> {
    to_vec_dyn(&value)
}

pub fn to_vec_pretty<T: Serialize + ?Sized>(value: &T) -> serde_json::Result<Vec<u8>> {
    to_vec_pretty_dyn(&value)
}

pub fn to_string<T: Serialize + ?Sized>(value: &T) -> serde_json::Result<String> {
    to_string_dyn(&value)
}

pub fn to_string_pretty<T: Serialize + ?Sized>(value: &T) -> serde_json::Result<String> {
    to_string_pretty_dyn(&value)
}

pub fn to_value<T: Serialize>(value: T) -> serde_json::Result<Value> {
    to_value_dyn(&value)
}

pub fn deserialize_empty_vec<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: de::Deserializer<'de>,
{
    let items = <Vec<de::IgnoredAny> as serde::Deserialize>::deserialize(deserializer)?;
    if !items.is_empty() {
        return Err(de::Error::custom("uncompiled collection must be empty"));
    }
    Ok(Vec::new())
}

pub fn serialize_empty_vec<S, T>(items: &[T], serializer: S) -> Result<S::Ok, S::Error>
where
    S: ser::Serializer,
{
    if !items.is_empty() {
        return Err(ser::Error::custom("uncompiled collection must be empty"));
    }
    <[(); 0] as Serialize>::serialize(&[], serializer)
}

struct CompactVecSerializer<'a>(&'a mut Vec<u8>);

struct CompactCompound<'a> {
    buf: &'a mut Vec<u8>,
    first: bool,
    close: &'static [u8],
}

impl<'a> SerializeSeq for CompactCompound<'a> {
    type Ok = ();
    type Error = serde_json::Error;
    fn serialize_element<T: ?Sized + Serialize>(&mut self, value: &T) -> serde_json::Result<()> {
        push_seq_sep(self.buf, &mut self.first);
        serialize_into_vec(self.buf, value)
    }
    fn end(self) -> serde_json::Result<()> {
        self.buf.extend_from_slice(self.close);
        Ok(())
    }
}

impl<'a> SerializeTuple for CompactCompound<'a> {
    type Ok = ();
    type Error = serde_json::Error;
    fn serialize_element<T: ?Sized + Serialize>(&mut self, value: &T) -> serde_json::Result<()> {
        SerializeSeq::serialize_element(self, value)
    }
    fn end(self) -> serde_json::Result<()> {
        SerializeSeq::end(self)
    }
}

impl<'a> SerializeTupleStruct for CompactCompound<'a> {
    type Ok = ();
    type Error = serde_json::Error;
    fn serialize_field<T: ?Sized + Serialize>(&mut self, value: &T) -> serde_json::Result<()> {
        SerializeSeq::serialize_element(self, value)
    }
    fn end(self) -> serde_json::Result<()> {
        SerializeSeq::end(self)
    }
}

impl<'a> SerializeTupleVariant for CompactCompound<'a> {
    type Ok = ();
    type Error = serde_json::Error;
    fn serialize_field<T: ?Sized + Serialize>(&mut self, value: &T) -> serde_json::Result<()> {
        SerializeSeq::serialize_element(self, value)
    }
    fn end(self) -> serde_json::Result<()> {
        SerializeSeq::end(self)
    }
}

impl<'a> SerializeMap for CompactCompound<'a> {
    type Ok = ();
    type Error = serde_json::Error;
    fn serialize_key<T: ?Sized + Serialize>(&mut self, key: &T) -> serde_json::Result<()> {
        push_seq_sep(self.buf, &mut self.first);
        key.serialize(CompactMapKeySerializer(self.buf))?;
        self.buf.push(b':');
        Ok(())
    }
    fn serialize_value<T: ?Sized + Serialize>(&mut self, value: &T) -> serde_json::Result<()> {
        serialize_into_vec(self.buf, value)
    }
    fn end(self) -> serde_json::Result<()> {
        self.buf.extend_from_slice(self.close);
        Ok(())
    }
}

impl<'a> SerializeStruct for CompactCompound<'a> {
    type Ok = ();
    type Error = serde_json::Error;
    fn serialize_field<T: ?Sized + Serialize>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> serde_json::Result<()> {
        push_field_key(self.buf, &mut self.first, key);
        serialize_into_vec(self.buf, value)
    }
    fn end(self) -> serde_json::Result<()> {
        self.buf.extend_from_slice(self.close);
        Ok(())
    }
}

impl<'a> SerializeStructVariant for CompactCompound<'a> {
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

impl<'a> ser::Serializer for CompactVecSerializer<'a> {
    type Ok = ();
    type Error = serde_json::Error;
    type SerializeSeq = CompactCompound<'a>;
    type SerializeTuple = CompactCompound<'a>;
    type SerializeTupleStruct = CompactCompound<'a>;
    type SerializeTupleVariant = CompactCompound<'a>;
    type SerializeMap = CompactCompound<'a>;
    type SerializeStruct = CompactCompound<'a>;
    type SerializeStructVariant = CompactCompound<'a>;

    fn serialize_bool(self, v: bool) -> serde_json::Result<()> {
        self.0.extend_from_slice(if v { b"true" } else { b"false" });
        Ok(())
    }
    fn serialize_i8(self, v: i8) -> serde_json::Result<()> {
        push_i64(self.0, v as i64);
        Ok(())
    }
    fn serialize_i16(self, v: i16) -> serde_json::Result<()> {
        push_i64(self.0, v as i64);
        Ok(())
    }
    fn serialize_i32(self, v: i32) -> serde_json::Result<()> {
        push_i64(self.0, v as i64);
        Ok(())
    }
    fn serialize_i64(self, v: i64) -> serde_json::Result<()> {
        push_i64(self.0, v);
        Ok(())
    }
    fn serialize_i128(self, v: i128) -> serde_json::Result<()> {
        serde_json::to_writer(&mut *self.0, &v)
    }
    fn serialize_u8(self, v: u8) -> serde_json::Result<()> {
        push_u64(self.0, v as u64);
        Ok(())
    }
    fn serialize_u16(self, v: u16) -> serde_json::Result<()> {
        push_u64(self.0, v as u64);
        Ok(())
    }
    fn serialize_u32(self, v: u32) -> serde_json::Result<()> {
        push_u64(self.0, v as u64);
        Ok(())
    }
    fn serialize_u64(self, v: u64) -> serde_json::Result<()> {
        push_u64(self.0, v);
        Ok(())
    }
    fn serialize_u128(self, v: u128) -> serde_json::Result<()> {
        serde_json::to_writer(&mut *self.0, &v)
    }
    fn serialize_f32(self, v: f32) -> serde_json::Result<()> {
        if v.is_nan() || v.is_infinite() {
            self.0.extend_from_slice(b"null");
            Ok(())
        } else {
            serde_json::to_writer(&mut *self.0, &v)
        }
    }
    fn serialize_f64(self, v: f64) -> serde_json::Result<()> {
        push_f64(self.0, v)
    }
    fn serialize_char(self, v: char) -> serde_json::Result<()> {
        let mut tmp = [0u8; 4];
        push_escaped_str(self.0, v.encode_utf8(&mut tmp));
        Ok(())
    }
    fn serialize_str(self, v: &str) -> serde_json::Result<()> {
        push_escaped_str(self.0, v);
        Ok(())
    }
    fn serialize_bytes(self, v: &[u8]) -> serde_json::Result<()> {
        let mut seq = self.serialize_seq(Some(v.len()))?;
        for b in v {
            SerializeSeq::serialize_element(&mut seq, b)?;
        }
        SerializeSeq::end(seq)
    }
    fn serialize_none(self) -> serde_json::Result<()> {
        self.0.extend_from_slice(b"null");
        Ok(())
    }
    fn serialize_some<T: ?Sized + Serialize>(self, value: &T) -> serde_json::Result<()> {
        serialize_into_vec(self.0, value)
    }
    fn serialize_unit(self) -> serde_json::Result<()> {
        self.0.extend_from_slice(b"null");
        Ok(())
    }
    fn serialize_unit_struct(self, _name: &'static str) -> serde_json::Result<()> {
        self.0.extend_from_slice(b"null");
        Ok(())
    }
    fn serialize_unit_variant(
        self,
        _name: &'static str,
        _variant_index: u32,
        variant: &'static str,
    ) -> serde_json::Result<()> {
        push_escaped_str(self.0, variant);
        Ok(())
    }
    fn serialize_newtype_struct<T: ?Sized + Serialize>(
        self,
        _name: &'static str,
        value: &T,
    ) -> serde_json::Result<()> {
        serialize_into_vec(self.0, value)
    }
    fn serialize_newtype_variant<T: ?Sized + Serialize>(
        self,
        _name: &'static str,
        _variant_index: u32,
        variant: &'static str,
        value: &T,
    ) -> serde_json::Result<()> {
        self.0.push(b'{');
        push_escaped_str(self.0, variant);
        self.0.push(b':');
        serialize_into_vec(self.0, value)?;
        self.0.push(b'}');
        Ok(())
    }
    fn serialize_seq(self, _len: Option<usize>) -> serde_json::Result<Self::SerializeSeq> {
        self.0.push(b'[');
        Ok(CompactCompound {
            buf: self.0,
            first: true,
            close: b"]",
        })
    }
    fn serialize_tuple(self, len: usize) -> serde_json::Result<Self::SerializeTuple> {
        self.serialize_seq(Some(len))
    }
    fn serialize_tuple_struct(
        self,
        _name: &'static str,
        len: usize,
    ) -> serde_json::Result<Self::SerializeTupleStruct> {
        self.serialize_seq(Some(len))
    }
    fn serialize_tuple_variant(
        self,
        _name: &'static str,
        _variant_index: u32,
        variant: &'static str,
        _len: usize,
    ) -> serde_json::Result<Self::SerializeTupleVariant> {
        self.0.push(b'{');
        push_escaped_str(self.0, variant);
        self.0.extend_from_slice(b":[");
        Ok(CompactCompound {
            buf: self.0,
            first: true,
            close: b"]}",
        })
    }
    fn serialize_map(self, _len: Option<usize>) -> serde_json::Result<Self::SerializeMap> {
        self.0.push(b'{');
        Ok(CompactCompound {
            buf: self.0,
            first: true,
            close: b"}",
        })
    }
    fn serialize_struct(
        self,
        _name: &'static str,
        len: usize,
    ) -> serde_json::Result<Self::SerializeStruct> {
        self.serialize_map(Some(len))
    }
    fn serialize_struct_variant(
        self,
        _name: &'static str,
        _variant_index: u32,
        variant: &'static str,
        _len: usize,
    ) -> serde_json::Result<Self::SerializeStructVariant> {
        self.0.push(b'{');
        push_escaped_str(self.0, variant);
        self.0.extend_from_slice(b":{");
        Ok(CompactCompound {
            buf: self.0,
            first: true,
            close: b"}}",
        })
    }
}

struct CompactMapKeySerializer<'a>(&'a mut Vec<u8>);

impl<'a> ser::Serializer for CompactMapKeySerializer<'a> {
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
        push_escaped_str(self.0, v);
        Ok(())
    }
    fn serialize_unit_variant(
        self,
        _name: &'static str,
        _variant_index: u32,
        variant: &'static str,
    ) -> serde_json::Result<()> {
        push_escaped_str(self.0, variant);
        Ok(())
    }
    fn serialize_newtype_struct<T: ?Sized + Serialize>(
        self,
        _name: &'static str,
        value: &T,
    ) -> serde_json::Result<()> {
        value.serialize(self)
    }
    fn serialize_bool(self, v: bool) -> serde_json::Result<()> {
        push_escaped_str(self.0, if v { "true" } else { "false" });
        Ok(())
    }
    fn serialize_i8(self, v: i8) -> serde_json::Result<()> {
        self.serialize_i64(v as i64)
    }
    fn serialize_i16(self, v: i16) -> serde_json::Result<()> {
        self.serialize_i64(v as i64)
    }
    fn serialize_i32(self, v: i32) -> serde_json::Result<()> {
        self.serialize_i64(v as i64)
    }
    fn serialize_i64(self, v: i64) -> serde_json::Result<()> {
        self.0.push(b'"');
        push_i64(self.0, v);
        self.0.push(b'"');
        Ok(())
    }
    fn serialize_i128(self, v: i128) -> serde_json::Result<()> {
        self.0.push(b'"');
        push_i128(self.0, v);
        self.0.push(b'"');
        Ok(())
    }
    fn serialize_u8(self, v: u8) -> serde_json::Result<()> {
        self.serialize_u64(v as u64)
    }
    fn serialize_u16(self, v: u16) -> serde_json::Result<()> {
        self.serialize_u64(v as u64)
    }
    fn serialize_u32(self, v: u32) -> serde_json::Result<()> {
        self.serialize_u64(v as u64)
    }
    fn serialize_u64(self, v: u64) -> serde_json::Result<()> {
        self.0.push(b'"');
        push_u64(self.0, v);
        self.0.push(b'"');
        Ok(())
    }
    fn serialize_u128(self, v: u128) -> serde_json::Result<()> {
        self.0.push(b'"');
        push_u128(self.0, v);
        self.0.push(b'"');
        Ok(())
    }
    fn serialize_char(self, v: char) -> serde_json::Result<()> {
        let mut tmp = [0u8; 4];
        push_escaped_str(self.0, v.encode_utf8(&mut tmp));
        Ok(())
    }
    fn serialize_f32(self, _v: f32) -> serde_json::Result<()> {
        Err(ser_err("key must be a string"))
    }
    fn serialize_f64(self, _v: f64) -> serde_json::Result<()> {
        Err(ser_err("key must be a string"))
    }
    fn serialize_bytes(self, _v: &[u8]) -> serde_json::Result<()> {
        Err(ser_err("key must be a string"))
    }
    fn serialize_none(self) -> serde_json::Result<()> {
        Err(ser_err("key must be a string"))
    }
    fn serialize_some<T: ?Sized + Serialize>(self, v: &T) -> serde_json::Result<()> {
        v.serialize(self)
    }
    fn serialize_unit(self) -> serde_json::Result<()> {
        Err(ser_err("key must be a string"))
    }
    fn serialize_unit_struct(self, _name: &'static str) -> serde_json::Result<()> {
        Err(ser_err("key must be a string"))
    }
    fn serialize_newtype_variant<T: ?Sized + Serialize>(
        self,
        _name: &'static str,
        _idx: u32,
        _variant: &'static str,
        _v: &T,
    ) -> serde_json::Result<()> {
        Err(ser_err("key must be a string"))
    }
    fn serialize_seq(self, _len: Option<usize>) -> serde_json::Result<Self::SerializeSeq> {
        Err(ser_err("key must be a string"))
    }
    fn serialize_tuple(self, _len: usize) -> serde_json::Result<Self::SerializeTuple> {
        Err(ser_err("key must be a string"))
    }
    fn serialize_tuple_struct(
        self,
        _name: &'static str,
        _len: usize,
    ) -> serde_json::Result<Self::SerializeTupleStruct> {
        Err(ser_err("key must be a string"))
    }
    fn serialize_tuple_variant(
        self,
        _name: &'static str,
        _idx: u32,
        _variant: &'static str,
        _len: usize,
    ) -> serde_json::Result<Self::SerializeTupleVariant> {
        Err(ser_err("key must be a string"))
    }
    fn serialize_map(self, _len: Option<usize>) -> serde_json::Result<Self::SerializeMap> {
        Err(ser_err("key must be a string"))
    }
    fn serialize_struct(
        self,
        _name: &'static str,
        _len: usize,
    ) -> serde_json::Result<Self::SerializeStruct> {
        Err(ser_err("key must be a string"))
    }
    fn serialize_struct_variant(
        self,
        _name: &'static str,
        _idx: u32,
        _variant: &'static str,
        _len: usize,
    ) -> serde_json::Result<Self::SerializeStructVariant> {
        Err(ser_err("key must be a string"))
    }
}

#[inline(never)]
fn drop_owned_value(value: Value) {
    drop(value);
}

#[inline(never)]
fn from_value_ref_dyn(value: &Value, out: &mut dyn TopStreamDeserialize) -> serde_json::Result<()> {
    let bytes = value_to_vec(value)?;
    from_slice_stream_dyn(&bytes, out)
}

#[inline(never)]
fn from_value_dyn(value: Value, out: &mut dyn TopStreamDeserialize) -> serde_json::Result<()> {
    let result = from_value_ref_dyn(&value, out);
    drop_owned_value(value);
    result
}

pub fn from_value_ref<T: DeserializeOwned>(value: &Value) -> serde_json::Result<T> {
    let mut slot = None;
    from_value_ref_dyn(value, &mut slot)?;
    Ok(slot.unwrap())
}

pub fn from_slice<T: DeserializeOwned>(bytes: &[u8]) -> serde_json::Result<T> {
    let mut slot = None;
    from_slice_stream_dyn(bytes, &mut slot)?;
    Ok(slot.unwrap())
}

pub fn from_str<T: DeserializeOwned>(s: &str) -> serde_json::Result<T> {
    from_slice(s.as_bytes())
}

pub fn from_value<T: DeserializeOwned>(value: Value) -> serde_json::Result<T> {
    let mut slot = None;
    from_value_dyn(value, &mut slot)?;
    Ok(slot.unwrap())
}
