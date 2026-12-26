//! Stack-local decoded JSON cache scoped strictly to one write-locked `apply_transaction`.
//!
//! Never escapes the backend write lock (preventing multi-process TOCTOU stale reads),
//! isolates `before` vs `after` images, separates polymorphic namespaces by `TypeId`,
//! shares `Rc<T>` for unchanged keys, and never caches decode errors.

use std::any::{Any, TypeId};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use bm_core::{Error, Result};
use serde::de::DeserializeOwned;
use serde_json::Value;

use super::BackendTransactionState;

type CacheKey = (TypeId, String, String);

pub(crate) struct DecodedTxImage<'a> {
    before: &'a BackendTransactionState,
    after: &'a BackendTransactionState,
    changed_json: &'a BTreeSet<(String, String)>,
    before_cache: RefCell<BTreeMap<CacheKey, Rc<dyn Any>>>,
    after_cache: RefCell<BTreeMap<CacheKey, Rc<dyn Any>>>,
}

impl<'a> DecodedTxImage<'a> {
    pub(crate) fn new(
        before: &'a BackendTransactionState,
        after: &'a BackendTransactionState,
        changed_json: &'a BTreeSet<(String, String)>,
    ) -> Self {
        Self {
            before,
            after,
            changed_json,
            before_cache: RefCell::new(BTreeMap::new()),
            after_cache: RefCell::new(BTreeMap::new()),
        }
    }

    pub(crate) fn before_doc<T: DeserializeOwned + 'static>(
        &self,
        namespace: &str,
        key: &str,
        map_err: impl FnOnce(serde_json::Error) -> Error,
    ) -> Result<Option<Rc<T>>> {
        decode_cached_in_map(
            &self.before.json,
            &self.before_cache,
            namespace,
            key,
            map_err,
        )
    }

    pub(crate) fn after_doc<T: DeserializeOwned + 'static>(
        &self,
        namespace: &str,
        key: &str,
        map_err: impl FnOnce(serde_json::Error) -> Error,
    ) -> Result<Option<Rc<T>>> {
        let addr = (namespace.to_string(), key.to_string());
        if !self.changed_json.contains(&addr) {
            return decode_cached_in_map(
                &self.before.json,
                &self.before_cache,
                namespace,
                key,
                map_err,
            );
        }
        decode_cached_in_map(&self.after.json, &self.after_cache, namespace, key, map_err)
    }
}

fn decode_cached_in_map<T: DeserializeOwned + 'static>(
    json: &BTreeMap<(String, String), Value>,
    cache: &RefCell<BTreeMap<CacheKey, Rc<dyn Any>>>,
    namespace: &str,
    key: &str,
    map_err: impl FnOnce(serde_json::Error) -> Error,
) -> Result<Option<Rc<T>>> {
    let cache_key = (TypeId::of::<T>(), namespace.to_string(), key.to_string());
    if let Some(hit) = cache.borrow().get(&cache_key) {
        let typed = Rc::clone(hit)
            .downcast::<T>()
            .expect("DecodedTxImage cache key includes TypeId");
        return Ok(Some(typed));
    }
    let Some(value) = json.get(&(namespace.to_string(), key.to_string())) else {
        return Ok(None);
    };
    let decoded: T = bm_core::compact_runtime::json::from_value_ref(value).map_err(map_err)?;
    let rc = Rc::new(decoded);
    cache.borrow_mut().insert(cache_key, rc.clone());
    Ok(Some(rc))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;
    use serde_json::json;

    #[derive(Debug, PartialEq, Eq, Deserialize)]
    struct DocA {
        a: u32,
    }

    #[derive(Debug, PartialEq, Eq, Deserialize)]
    struct DocB {
        b: String,
    }

    fn state_with(entries: &[(&str, &str, Value)]) -> BackendTransactionState {
        let mut json = BTreeMap::new();
        for (ns, key, val) in entries {
            json.insert(((*ns).to_string(), (*key).to_string()), val.clone());
        }
        BackendTransactionState {
            json,
            blobs: BTreeMap::new(),
            events: Vec::new(),
        }
    }

    #[test]
    fn decoded_tx_image_shares_unchanged_isolates_changed_and_type_ids_and_never_caches_errors() {
        let before = state_with(&[
            ("ns", "unchanged", json!({"a": 1})),
            ("ns", "changed", json!({"a": 2})),
            ("poly", "k", json!({"a": 3, "b": "hi"})),
            ("ns", "bad", json!({"a": "not_u32"})),
        ]);
        let after = state_with(&[
            ("ns", "unchanged", json!({"a": 1})),
            ("ns", "changed", json!({"a": 99})),
            ("poly", "k", json!({"a": 3, "b": "hi"})),
            ("ns", "bad", json!({"a": "not_u32"})),
        ]);
        let mut changed = BTreeSet::new();
        changed.insert(("ns".to_string(), "changed".to_string()));
        let tx = DecodedTxImage::new(&before, &after, &changed);

        // Unchanged key shares the exact Rc allocation between before and after.
        let b_unch = tx
            .before_doc::<DocA>("ns", "unchanged", |e| Error::config("s1", e.to_string()))
            .unwrap()
            .unwrap();
        let a_unch = tx
            .after_doc::<DocA>("ns", "unchanged", |e| Error::config("s1", e.to_string()))
            .unwrap()
            .unwrap();
        assert!(Rc::ptr_eq(&b_unch, &a_unch));

        // Changed key keeps before and after strictly isolated.
        let b_ch = tx
            .before_doc::<DocA>("ns", "changed", |e| Error::config("s1", e.to_string()))
            .unwrap()
            .unwrap();
        let a_ch = tx
            .after_doc::<DocA>("ns", "changed", |e| Error::config("s1", e.to_string()))
            .unwrap()
            .unwrap();
        assert_eq!(b_ch.a, 2);
        assert_eq!(a_ch.a, 99);
        assert!(!Rc::ptr_eq(&b_ch, &a_ch));

        // Polymorphic namespace with same (ns, key) isolates by TypeId.
        let poly_a = tx
            .after_doc::<DocA>("poly", "k", |e| Error::config("s1", e.to_string()))
            .unwrap()
            .unwrap();
        let poly_b = tx
            .after_doc::<DocB>("poly", "k", |e| Error::config("s1", e.to_string()))
            .unwrap()
            .unwrap();
        assert_eq!(poly_a.a, 3);
        assert_eq!(poly_b.b, "hi");

        // Decode errors are never cached and preserve caller error stage.
        let err1 = tx
            .after_doc::<DocA>("ns", "bad", |e| Error::config("stage_one", e.to_string()))
            .unwrap_err();
        let err2 = tx
            .after_doc::<DocA>("ns", "bad", |e| Error::config("stage_two", e.to_string()))
            .unwrap_err();
        assert_eq!(err1.stage(), "stage_one");
        assert_eq!(err2.stage(), "stage_two");
    }
}
