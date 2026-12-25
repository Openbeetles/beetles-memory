//! Compact JSON codec bridge and zero-allocation stable sorting helpers.
//!
//! Routing JSON `Value` conversions and string parsing through a single byte-slice
//! `serde_json::{to_vec, from_slice}` pair collapses per-type serde monomorphizations
//! from up to four state machines down to one serializer and one deserializer.
//! Likewise, `CompactSortExt` provides an exact stable binary-insertion sort for
//! runtime-bounded slices without pulling `driftsort` (~10-15 KB per type) into
//! constrained embedded targets.

use core::cmp::Ordering;

#[path = "compact_runtime/digest.rs"]
pub mod digest;
#[path = "compact_runtime/stream_de.rs"]
mod stream_de;

pub mod json {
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

    pub fn deserialize_none_opt<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
    where
        D: de::Deserializer<'de>,
    {
        let opt = <Option<de::IgnoredAny> as serde::Deserialize>::deserialize(deserializer)?;
        if opt.is_some() {
            return Err(de::Error::custom("uncompiled field must be null or absent"));
        }
        Ok(None)
    }

    pub fn serialize_none_opt<S, T>(value: &Option<T>, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: ser::Serializer,
    {
        if value.is_some() {
            return Err(ser::Error::custom("uncompiled field must be None"));
        }
        serializer.serialize_none()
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
        fn serialize_element<T: ?Sized + Serialize>(
            &mut self,
            value: &T,
        ) -> serde_json::Result<()> {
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
        fn serialize_some<T: ?Sized + Serialize>(self, _v: &T) -> serde_json::Result<()> {
            Err(ser_err("key must be a string"))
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
    fn from_value_ref_dyn(
        value: &Value,
        out: &mut dyn TopStreamDeserialize,
    ) -> serde_json::Result<()> {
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
}

pub fn stable_sort_by<T, F>(slice: &mut [T], mut compare: F)
where
    F: FnMut(&T, &T) -> Ordering,
{
    #[cfg(not(feature = "target-esp"))]
    if slice.len() > 512 {
        slice.sort_by(compare);
        return;
    }
    let len = slice.len();
    for i in 1..len {
        let mut left = 0usize;
        let mut right = i;
        while left < right {
            let mid = left + ((right - left) >> 1);
            if compare(&slice[i], &slice[mid]) == Ordering::Less {
                right = mid;
            } else {
                left = mid + 1;
            }
        }
        if left < i {
            // SAFETY: `0 <= left < i < len`, `compare` already finished without panicking,
            // and shifting `[left..i]` right by 1 to place `slice[i]` at `left` cannot panic.
            unsafe {
                let base = slice.as_mut_ptr();
                let item = core::ptr::read(base.add(i));
                core::ptr::copy(base.add(left), base.add(left + 1), i - left);
                core::ptr::write(base.add(left), item);
            }
        }
    }
}

pub trait CompactSortExt<T> {
    fn compact_sort(&mut self)
    where
        T: Ord;

    fn compact_sort_by<F>(&mut self, compare: F)
    where
        F: FnMut(&T, &T) -> Ordering;

    fn compact_sort_by_key<K, F>(&mut self, f: F)
    where
        F: FnMut(&T) -> K,
        K: Ord;
}

impl<T> CompactSortExt<T> for [T] {
    fn compact_sort(&mut self)
    where
        T: Ord,
    {
        stable_sort_by(self, Ord::cmp);
    }

    fn compact_sort_by<F>(&mut self, compare: F)
    where
        F: FnMut(&T, &T) -> Ordering,
    {
        stable_sort_by(self, compare);
    }

    fn compact_sort_by_key<K, F>(&mut self, mut f: F)
    where
        F: FnMut(&T) -> K,
        K: Ord,
    {
        stable_sort_by(self, |left, right| f(left).cmp(&f(right)));
    }
}

pub trait CompactBTreeExt: Iterator + Sized {
    fn collect_btree_map<K: Ord, V>(self) -> std::collections::BTreeMap<K, V>
    where
        Self: Iterator<Item = (K, V)>,
    {
        let mut map = std::collections::BTreeMap::new();
        for (k, v) in self {
            map.insert(k, v);
        }
        map
    }

    fn collect_btree_set<T: Ord>(self) -> std::collections::BTreeSet<T>
    where
        Self: Iterator<Item = T>,
    {
        let mut set = std::collections::BTreeSet::new();
        for item in self {
            set.insert(item);
        }
        set
    }

    fn try_collect_btree_map<K: Ord, V, E>(
        self,
    ) -> core::result::Result<std::collections::BTreeMap<K, V>, E>
    where
        Self: Iterator<Item = core::result::Result<(K, V), E>>,
    {
        let mut map = std::collections::BTreeMap::new();
        for item in self {
            let (k, v) = item?;
            map.insert(k, v);
        }
        Ok(map)
    }

    fn try_collect_btree_set<T: Ord, E>(
        self,
    ) -> core::result::Result<std::collections::BTreeSet<T>, E>
    where
        Self: Iterator<Item = core::result::Result<T, E>>,
    {
        let mut set = std::collections::BTreeSet::new();
        for item in self {
            set.insert(item?);
        }
        Ok(set)
    }
}

impl<I: Iterator> CompactBTreeExt for I {}

pub fn btree_map<K: Ord, V, const N: usize>(
    items: [(K, V); N],
) -> std::collections::BTreeMap<K, V> {
    items.into_iter().collect_btree_map()
}

pub fn btree_set<T: Ord, const N: usize>(items: [T; N]) -> std::collections::BTreeSet<T> {
    items.into_iter().collect_btree_set()
}

#[cfg(test)]
mod tests {
    use super::{json, CompactSortExt};
    use serde::{Deserialize, Serialize};

    #[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
    struct Sample {
        key: u32,
        seq: usize,
        label: String,
    }

    #[test]
    fn compact_sort_matches_std_stable_sort_with_duplicate_keys() {
        let seed = vec![
            Sample {
                key: 3,
                seq: 0,
                label: "a".into(),
            },
            Sample {
                key: 1,
                seq: 1,
                label: "b".into(),
            },
            Sample {
                key: 3,
                seq: 2,
                label: "c".into(),
            },
            Sample {
                key: 2,
                seq: 3,
                label: "d".into(),
            },
            Sample {
                key: 1,
                seq: 4,
                label: "e".into(),
            },
            Sample {
                key: 3,
                seq: 5,
                label: "f".into(),
            },
        ];
        let mut actual = seed.clone();
        let mut expected = seed;
        actual.compact_sort_by_key(|item| item.key);
        expected.sort_by_key(|item| item.key);
        assert_eq!(actual, expected);
    }

    #[test]
    fn compact_json_value_and_string_bridges_match_serde_json() {
        let sample = Sample {
            key: u32::MAX,
            seq: 42,
            label: "hello\n\"world\"".into(),
        };
        let via_compact = json::to_value(&sample).unwrap();
        let via_std = serde_json::to_value(&sample).unwrap();
        assert_eq!(via_compact, via_std);
        assert_eq!(json::from_value::<Sample>(via_compact).unwrap(), sample);

        let text = json::to_string(&sample).unwrap();
        assert_eq!(text, serde_json::to_string(&sample).unwrap());
        assert_eq!(json::from_str::<Sample>(&text).unwrap(), sample);
    }

    #[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct StrictEnvelope {
        id: String,
        count: i64,
    }

    #[test]
    fn stream_deserializer_handles_surrogates_strict_fields_and_trailing_bytes() {
        let raw = r#"{"id":"rocket \uD83D\uDE80 \n\"ok\"","count":-99}"#;
        let parsed: StrictEnvelope = json::from_str(raw).unwrap();
        assert_eq!(parsed.id, "rocket 🚀 \n\"ok\"");
        assert_eq!(parsed.count, -99);

        let unknown = r#"{"id":"x","count":1,"extra":true}"#;
        let err = json::from_str::<StrictEnvelope>(unknown).unwrap_err();
        assert!(err.to_string().contains("unknown field"), "{err}");

        assert!(json::from_str::<StrictEnvelope>(r#"{"id":"x","count":1} trailing"#).is_err());
    }

    #[test]
    fn stream_deserializer_rejects_unknown_fields_on_previously_missed_production_types() {
        use crate::bus::IngressKind;
        use crate::memory::authorization::Audience;
        use crate::memory::{
            BeginTurnIntent, ConversationKey, FinishTurnIntent, MemoryMutationBusinessResult,
            MemoryTurnProtocol, MemoryTurnSource, StaleOpenTurnPolicy, SubjectRegistry,
            TranscriptTurnHeader, TurnDeliveryLedger, TurnTerminalStatus,
        };

        let inject_extra = |mut value: serde_json::Value| -> String {
            value
                .as_object_mut()
                .expect("json object")
                .insert("__unexpected_extra_field".to_string(), serde_json::json!(1));
            serde_json::to_string(&value).expect("stringify")
        };

        // 1. SubjectRegistry (previously missed struct)
        let registry = SubjectRegistry::empty("space-1");
        let raw = inject_extra(json::to_value(&registry).expect("serialize registry"));
        let err = json::from_str::<SubjectRegistry>(&raw).unwrap_err();
        assert!(err.to_string().contains("unknown field"), "{err}");

        // 2. BeginTurnIntent (previously missed struct)
        let key = ConversationKey::new("space-1", "sdk.direct", "conv-1").expect("key");
        let begin = BeginTurnIntent {
            key: key.clone(),
            turn_id: "turn-1".to_string(),
            parent_turn_id: None,
            supersedes_turn_id: None,
            stale_open_turn_policy: StaleOpenTurnPolicy::default(),
            initial_items: Vec::new(),
            source: MemoryTurnSource {
                ingress: IngressKind::User,
                channel: "sdk.direct".to_string(),
                provider: None,
                protocol: MemoryTurnProtocol::Native,
                endpoint: None,
                model_alias: None,
                model_resolved: None,
                request_id: None,
                client_conversation_hint: None,
            },
            actor: None,
            mounted_relationship_id: None,
            host_refs: Vec::new(),
            now_secs: 100,
        };
        let raw = inject_extra(json::to_value(&begin).expect("serialize begin"));
        let err = json::from_str::<BeginTurnIntent>(&raw).unwrap_err();
        assert!(err.to_string().contains("unknown field"), "{err}");

        // 3. FinishTurnIntent (previously missed struct)
        let finish = FinishTurnIntent {
            key: key.clone(),
            turn_id: "turn-1".to_string(),
            terminal_status: TurnTerminalStatus::Completed,
            execution_observation: None,
            learning_input: None,
            selection_receipt_id: None,
            now_secs: 101,
        };
        let raw = inject_extra(json::to_value(&finish).expect("serialize finish"));
        let err = json::from_str::<FinishTurnIntent>(&raw).unwrap_err();
        assert!(err.to_string().contains("unknown field"), "{err}");

        // 4. TranscriptTurnHeader (previously missed struct)
        let header_err = json::from_str::<TranscriptTurnHeader>(
            r#"{"__unexpected_extra_field":1,"turn_id":"t-1"}"#,
        )
        .unwrap_err();
        assert!(
            header_err.to_string().contains("unknown field"),
            "{header_err}"
        );

        // 5. Externally-tagged struct-variant enums (previously missed)
        let audience = Audience::Space {
            publication_id: "pub-1".to_string(),
        };
        let mut audience_val = json::to_value(&audience).expect("serialize audience");
        audience_val["space"]
            .as_object_mut()
            .expect("space variant object")
            .insert("__unexpected_extra_field".to_string(), serde_json::json!(1));
        let audience_err =
            json::from_str::<Audience>(&serde_json::to_string(&audience_val).unwrap()).unwrap_err();
        assert!(
            audience_err.to_string().contains("unknown field"),
            "{audience_err}"
        );

        let biz = MemoryMutationBusinessResult::VisualWithdrawal {
            owner_effect_digest: "a".repeat(64),
            deleted: true,
            redacted_turns: 1,
        };
        let mut biz_val = json::to_value(&biz).expect("serialize business result");
        biz_val["VisualWithdrawal"]
            .as_object_mut()
            .expect("VisualWithdrawal variant object")
            .insert("__unexpected_extra_field".to_string(), serde_json::json!(1));
        let biz_err = json::from_str::<MemoryMutationBusinessResult>(
            &serde_json::to_string(&biz_val).unwrap(),
        )
        .unwrap_err();
        assert!(biz_err.to_string().contains("unknown field"), "{biz_err}");

        // 6. Non-deny struct (TurnDeliveryLedger) still accepts unknown fields
        let ledger: TurnDeliveryLedger =
            json::from_str(r#"{"edit_phase_header_updates_sent":2,"__unexpected_extra_field":1}"#)
                .expect("non-deny TurnDeliveryLedger ignores unknown fields");
        assert_eq!(ledger.edit_phase_header_updates_sent, 2);
    }

    #[test]
    fn streaming_sha256_digest_matches_canonical_tuple_json_bytes() {
        use sha2::{Digest, Sha256};
        let sample = Sample {
            key: 7,
            seq: 11,
            label: "a\"b\\c\n".into(),
        };
        let expected: [u8; 32] =
            Sha256::digest(serde_json::to_vec(&("domain_v1", 42u64, &sample)).unwrap()).into();
        let actual = super::digest::digest_json_parts(&[&"domain_v1", &42u64, &sample]).unwrap();
        assert_eq!(actual, expected);
    }
}
