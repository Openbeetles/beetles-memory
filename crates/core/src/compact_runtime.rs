//! Compact JSON codec bridge and zero-allocation stable sorting helpers.
//!
//! Routing JSON `Value` conversions and string parsing through a single byte-slice
//! `serde_json::{to_vec, from_slice}` pair collapses per-type serde monomorphizations
//! from up to four state machines down to one serializer and one deserializer.
//! Likewise, `CompactSortExt` provides an exact stable binary-insertion sort for
//! runtime-bounded slices without pulling `driftsort` (~10-15 KB per type) into
//! constrained embedded targets.

#![warn(dead_code, unused_imports)]

use core::cmp::Ordering;

#[path = "compact_runtime/digest.rs"]
pub mod digest;
#[cfg(feature = "target-esp")]
#[path = "compact_runtime/stream_de.rs"]
mod stream_de;

#[cfg(feature = "target-esp")]
#[path = "compact_runtime/esp_json.rs"]
pub mod json;

#[cfg(not(feature = "target-esp"))]
pub mod json {
    use serde::de::DeserializeOwned;
    use serde::Serialize;
    use serde_json::Value;

    #[inline]
    pub fn value_to_vec(value: &Value) -> serde_json::Result<Vec<u8>> {
        serde_json::to_vec(value)
    }

    #[inline]
    pub fn value_from_slice(bytes: &[u8]) -> serde_json::Result<Value> {
        serde_json::from_slice(bytes)
    }

    #[inline]
    pub fn to_vec<T: Serialize + ?Sized>(value: &T) -> serde_json::Result<Vec<u8>> {
        serde_json::to_vec(value)
    }

    #[inline]
    pub fn to_vec_pretty<T: Serialize + ?Sized>(value: &T) -> serde_json::Result<Vec<u8>> {
        serde_json::to_vec_pretty(value)
    }

    #[inline]
    pub fn to_string<T: Serialize + ?Sized>(value: &T) -> serde_json::Result<String> {
        serde_json::to_string(value)
    }

    #[inline]
    pub fn to_string_pretty<T: Serialize + ?Sized>(value: &T) -> serde_json::Result<String> {
        serde_json::to_string_pretty(value)
    }

    #[inline]
    pub fn to_value<T: Serialize>(value: T) -> serde_json::Result<Value> {
        serde_json::to_value(value)
    }

    #[inline]
    pub fn from_value_ref<T: DeserializeOwned>(value: &Value) -> serde_json::Result<T> {
        T::deserialize(value)
    }

    #[inline]
    pub fn from_slice<T: DeserializeOwned>(bytes: &[u8]) -> serde_json::Result<T> {
        serde_json::from_slice(bytes)
    }

    #[inline]
    pub fn from_str<T: DeserializeOwned>(s: &str) -> serde_json::Result<T> {
        serde_json::from_str(s)
    }

    #[inline]
    pub fn from_value<T: DeserializeOwned>(value: Value) -> serde_json::Result<T> {
        serde_json::from_value(value)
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

    #[test]
    fn streaming_sha256_digest_cross_platform_golden_vectors_and_map_keys() {
        use sha2::{Digest, Sha256};
        use std::collections::BTreeMap;

        let mut bool_map = BTreeMap::new();
        bool_map.insert(false, 1u32);
        bool_map.insert(true, 2u32);
        let mut i128_map = BTreeMap::new();
        i128_map.insert(-170141183460469231731687303715884105727i128, 3u32);
        let mut u128_map = BTreeMap::new();
        u128_map.insert(340282366920938463463374607431768211455u128, 4u32);

        let tuple_bytes = serde_json::to_vec(&(
            0.1f32,
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
            &bool_map,
            &i128_map,
            &u128_map,
        ))
        .expect("serde_json reference bytes");
        assert_eq!(
            std::str::from_utf8(&tuple_bytes).unwrap(),
            r#"[0.1,null,null,null,null,null,null,{"false":1,"true":2},{"-170141183460469231731687303715884105727":3},{"340282366920938463463374607431768211455":4}]"#
        );
        let expected_hex = super::digest::encode_hex_32(&Sha256::digest(&tuple_bytes).into());
        let actual_hex = super::digest::digest_json_parts_hex(&[
            &0.1f32,
            &f32::NAN,
            &f32::INFINITY,
            &f32::NEG_INFINITY,
            &f64::NAN,
            &f64::INFINITY,
            &f64::NEG_INFINITY,
            &bool_map,
            &i128_map,
            &u128_map,
        ])
        .expect("digest_json_parts_hex");
        assert_eq!(actual_hex, expected_hex);
        assert_eq!(
            actual_hex,
            "06a9fe5dad8a035a2985c60372669f9da157ba8d5cf8c604956ddf6287379698"
        );

        let mut opt_some_map: BTreeMap<Option<String>, u32> = BTreeMap::new();
        opt_some_map.insert(Some("k".to_string()), 1);
        let opt_some_expected = super::digest::encode_hex_32(
            &Sha256::digest(serde_json::to_vec(&(&opt_some_map,)).unwrap()).into(),
        );
        assert_eq!(
            super::digest::digest_json_parts_hex(&[&opt_some_map]).unwrap(),
            opt_some_expected
        );

        let mut opt_none_map: BTreeMap<Option<String>, u32> = BTreeMap::new();
        opt_none_map.insert(None, 1);
        assert!(
            super::digest::digest_json_parts(&[&opt_none_map]).is_err(),
            "None map key must fail identically across ESP and non-ESP"
        );
    }

    #[test]
    fn from_value_ref_supports_flatten_and_deny_unknown_fields() {
        #[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
        struct InnerMeta {
            tag: String,
        }

        #[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(deny_unknown_fields)]
        struct FlatStrict {
            id: String,
            #[serde(flatten)]
            meta: InnerMeta,
        }

        let valid = serde_json::json!({"id": "doc-1", "tag": "ok"});
        let parsed: FlatStrict = json::from_value_ref(&valid).expect("valid flatten");
        assert_eq!(
            parsed,
            FlatStrict {
                id: "doc-1".to_string(),
                meta: InnerMeta {
                    tag: "ok".to_string(),
                },
            }
        );

        let extra = serde_json::json!({"id": "doc-1", "tag": "ok", "unexpected": 9});
        let err = json::from_value_ref::<FlatStrict>(&extra).unwrap_err();
        assert!(err.to_string().contains("unknown field"), "{err}");
    }

    #[cfg(not(feature = "target-esp"))]
    #[test]
    fn non_esp_json_enforces_serde_json_recursion_depth_limit() {
        let mut deep_obj = String::new();
        for _ in 0..140 {
            deep_obj.push_str(r#"{"a":"#);
        }
        deep_obj.push('1');
        for _ in 0..140 {
            deep_obj.push('}');
        }
        assert!(json::from_str::<serde_json::Value>(&deep_obj).is_err());
        assert!(json::from_slice::<serde_json::Value>(deep_obj.as_bytes()).is_err());

        let mut deep_arr = String::new();
        for _ in 0..140 {
            deep_arr.push('[');
        }
        deep_arr.push('1');
        for _ in 0..140 {
            deep_arr.push(']');
        }
        assert!(json::from_str::<serde_json::Value>(&deep_arr).is_err());
        assert!(json::from_slice::<serde_json::Value>(deep_arr.as_bytes()).is_err());
    }

    #[test]
    fn compact_json_primitive_and_option_map_keys_round_trip_with_serde_json_parity() {
        fn assert_key_parity<K>(entries: &[(K, u32)])
        where
            K: Ord + Clone + core::fmt::Debug + Serialize + serde::de::DeserializeOwned,
        {
            let map: std::collections::BTreeMap<K, u32> = entries.iter().cloned().collect();
            let compact_bytes = json::to_vec(&map).expect("compact serialize map");
            let std_bytes = serde_json::to_vec(&map).expect("serde_json serialize map");
            assert_eq!(compact_bytes, std_bytes);
            let parsed: std::collections::BTreeMap<K, u32> =
                json::from_slice(&compact_bytes).expect("compact deserialize map");
            assert_eq!(parsed, map);
        }

        assert_key_parity(&[(false, 1), (true, 2)]);
        assert_key_parity(&[(i8::MIN, 1), (0_i8, 2), (i8::MAX, 3)]);
        assert_key_parity(&[(i16::MIN, 1), (i16::MAX, 2)]);
        assert_key_parity(&[(i32::MIN, 1), (i32::MAX, 2)]);
        assert_key_parity(&[(i64::MIN, 1), (i64::MAX, 2)]);
        assert_key_parity(&[(i128::MIN, 1), (-1_i128, 2), (0_i128, 3), (i128::MAX, 4)]);
        assert_key_parity(&[(0_u8, 1), (u8::MAX, 2)]);
        assert_key_parity(&[(0_u16, 1), (u16::MAX, 2)]);
        assert_key_parity(&[(0_u32, 1), (u32::MAX, 2)]);
        assert_key_parity(&[(0_u64, 1), (u64::MAX, 2)]);
        assert_key_parity(&[(0_u128, 1), (u128::MAX, 2)]);
        assert_key_parity(&[(Some(7_u32), 1), (Some(42_u32), 2)]);

        // Negative parity vectors: malformed integer/bool keys and Option::None key must fail identically.
        for bad_int in [
            r#"{"+1":1}"#,
            r#"{"01":1}"#,
            r#"{"-01":1}"#,
            r#"{"-0":1}"#,
            r#"{"":1}"#,
            r#"{"999":1}"#,
        ] {
            assert!(
                serde_json::from_str::<std::collections::BTreeMap<i8, u32>>(bad_int).is_err(),
                "serde_json baseline must reject {bad_int}"
            );
            assert!(
                json::from_slice::<std::collections::BTreeMap<i8, u32>>(bad_int.as_bytes())
                    .is_err(),
                "compact_runtime::json must reject {bad_int}"
            );
        }
        for bad_uint in [r#"{"+1":1}"#, r#"{"01":1}"#, r#"{"-1":1}"#, r#"{"256":1}"#] {
            assert!(serde_json::from_str::<std::collections::BTreeMap<u8, u32>>(bad_uint).is_err());
            assert!(
                json::from_slice::<std::collections::BTreeMap<u8, u32>>(bad_uint.as_bytes())
                    .is_err()
            );
        }
        for bad_bool in [r#"{"TRUE":1}"#, r#"{"1":1}"#, r#"{"":1}"#] {
            assert!(
                serde_json::from_str::<std::collections::BTreeMap<bool, u32>>(bad_bool).is_err()
            );
            assert!(
                json::from_slice::<std::collections::BTreeMap<bool, u32>>(bad_bool.as_bytes())
                    .is_err()
            );
        }
        let none_map: std::collections::BTreeMap<Option<u32>, u32> = [(None, 1)].into();
        assert!(serde_json::to_vec(&none_map).is_err());
        assert!(json::to_vec(&none_map).is_err());
    }
}
