//! Point-in-time `StorageSnapshot` view merging staged `OverlayState` over a base snapshot.

use std::collections::{BTreeMap, BTreeSet};

use bm_core::memory::ConversationCatalogHead;
use bm_core::Result;
use serde_json::Value;

use crate::storage::backend::StorageSnapshot;
use crate::storage::schema::{MESSAGE_INDEX_NAMESPACE, TRANSCRIPT_CATALOG_HEAD_NAMESPACE};
use crate::storage::transcript_index::{
    select_catalog_window, select_message_index_window, CatalogWindowQuery, MessageIndexWindowHit,
    MessageIndexWindowQuery,
};
use crate::storage::types::{MemoryStoreEvent, Precondition, StoreSnapshot, WritePrivilege};

#[derive(Clone, Default)]
pub(super) struct OverlayState {
    pub(super) json: BTreeMap<(String, String), Option<Value>>,
    pub(super) blobs: BTreeMap<(String, String), Option<Vec<u8>>>,
    pub(super) events: Vec<MemoryStoreEvent>,
    pub(super) event_ids: BTreeSet<String>,
    pub(super) deleted_event_ids: BTreeSet<String>,
    pub(super) base_preconditions: Vec<Precondition>,
    pub(super) staged_receipt_keys: BTreeSet<String>,
    pub(super) privilege: WritePrivilege,
    pub(super) tx_ids: Vec<String>,
}

impl OverlayState {
    pub(super) fn is_empty(&self) -> bool {
        self.json.is_empty()
            && self.blobs.is_empty()
            && self.events.is_empty()
            && self.deleted_event_ids.is_empty()
    }

    pub(super) fn has_json_overlay_in_ns(&self, ns: &str) -> bool {
        self.json
            .range((ns.to_string(), String::new())..)
            .next()
            .is_some_and(|((k_ns, _), _)| k_ns == ns)
    }

    pub(super) fn has_json_overlay_for_prefix(&self, ns: &str, prefix: &str) -> bool {
        self.json
            .range((ns.to_string(), prefix.to_string())..)
            .take_while(|((k_ns, k), _)| k_ns == ns && k.starts_with(prefix))
            .next()
            .is_some()
    }

    pub(super) fn has_json_key(&self, ns: &str, key: &str) -> bool {
        self.json.contains_key(&(ns.to_string(), key.to_string()))
    }

    pub(super) fn get_merged_json(
        &self,
        base: &dyn StorageSnapshot,
        ns: &str,
        key: &str,
    ) -> Result<Option<Value>> {
        if let Some(staged) = self.json.get(&(ns.to_string(), key.to_string())) {
            return Ok(staged.clone());
        }
        base.get_json(ns, key)
    }

    pub(super) fn list_merged_json_prefix(
        &self,
        base: &dyn StorageSnapshot,
        ns: &str,
        prefix: &str,
    ) -> Result<Vec<(String, Value)>> {
        if !self.has_json_overlay_for_prefix(ns, prefix) {
            return base.list_json_prefix(ns, prefix);
        }
        let mut merged: BTreeMap<String, Value> =
            base.list_json_prefix(ns, prefix)?.into_iter().collect();
        for ((k_ns, k), val) in self
            .json
            .range((ns.to_string(), prefix.to_string())..)
            .take_while(|((k_ns, k), _)| k_ns == ns && k.starts_with(prefix))
        {
            debug_assert_eq!(k_ns, ns);
            match val {
                Some(v) => {
                    merged.insert(k.clone(), v.clone());
                }
                None => {
                    merged.remove(k);
                }
            }
        }
        Ok(merged.into_iter().collect())
    }

    pub(super) fn get_merged_blob(
        &self,
        base: &dyn StorageSnapshot,
        ns: &str,
        key: &str,
    ) -> Result<Option<Vec<u8>>> {
        if let Some(staged) = self.blobs.get(&(ns.to_string(), key.to_string())) {
            return Ok(staged.clone());
        }
        base.get_blob(ns, key)
    }
}

pub(super) struct OverlaySnapshot<'a> {
    pub(super) base: &'a dyn StorageSnapshot,
    pub(super) base_generation: u64,
    pub(super) overlay: OverlayState,
}

impl StorageSnapshot for OverlaySnapshot<'_> {
    fn get_json(&self, namespace: &str, key: &str) -> Result<Option<Value>> {
        self.overlay.get_merged_json(self.base, namespace, key)
    }

    fn list_json_prefix(&self, namespace: &str, prefix: &str) -> Result<Vec<(String, Value)>> {
        self.overlay
            .list_merged_json_prefix(self.base, namespace, prefix)
    }

    fn list_json_range(
        &self,
        namespace: &str,
        start_inclusive: &str,
        end_inclusive: &str,
    ) -> Result<Vec<(String, Value)>> {
        if !self.overlay.has_json_overlay_in_ns(namespace) {
            return self
                .base
                .list_json_range(namespace, start_inclusive, end_inclusive);
        }
        let mut merged: BTreeMap<String, Value> = self
            .base
            .list_json_range(namespace, start_inclusive, end_inclusive)?
            .into_iter()
            .collect();
        for ((k_ns, k), val) in self
            .overlay
            .json
            .range((namespace.to_string(), start_inclusive.to_string())..)
            .take_while(|((k_ns, k), _)| k_ns == namespace && k.as_str() <= end_inclusive)
        {
            debug_assert_eq!(k_ns, namespace);
            match val {
                Some(v) => {
                    merged.insert(k.clone(), v.clone());
                }
                None => {
                    merged.remove(k);
                }
            }
        }
        Ok(merged.into_iter().collect())
    }

    fn list_json_keys_prefix_window(
        &self,
        namespace: &str,
        prefix: &str,
        after_key: Option<&str>,
        limit: usize,
    ) -> Result<Vec<String>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        if !self.overlay.has_json_overlay_for_prefix(namespace, prefix) {
            return self
                .base
                .list_json_keys_prefix_window(namespace, prefix, after_key, limit);
        }
        let rows = self.list_json_prefix(namespace, prefix)?;
        Ok(rows
            .into_iter()
            .map(|(k, _)| k)
            .filter(|k| after_key.is_none_or(|after| k.as_str() > after))
            .take(limit)
            .collect())
    }

    fn count_json_prefix(&self, namespace: &str, prefix: &str) -> Result<usize> {
        if !self.overlay.has_json_overlay_for_prefix(namespace, prefix) {
            return self.base.count_json_prefix(namespace, prefix);
        }
        Ok(self.list_json_prefix(namespace, prefix)?.len())
    }

    fn query_catalog_window(
        &self,
        query: &CatalogWindowQuery<'_>,
    ) -> Result<Vec<(String, ConversationCatalogHead)>> {
        if !self
            .overlay
            .has_json_overlay_in_ns(TRANSCRIPT_CATALOG_HEAD_NAMESPACE)
        {
            return self.base.query_catalog_window(query);
        }
        let rows = self.list_json_prefix(TRANSCRIPT_CATALOG_HEAD_NAMESPACE, "")?;
        select_catalog_window(query, rows.into_iter().map(Ok))
    }

    fn query_message_index_window(
        &self,
        query: &MessageIndexWindowQuery<'_>,
    ) -> Result<Vec<MessageIndexWindowHit>> {
        if !self.overlay.has_json_overlay_in_ns(MESSAGE_INDEX_NAMESPACE) {
            return self.base.query_message_index_window(query);
        }
        let rows = self.list_json_prefix(MESSAGE_INDEX_NAMESPACE, "")?;
        select_message_index_window(query, rows.into_iter().map(Ok))
    }

    fn get_blob(&self, namespace: &str, key: &str) -> Result<Option<Vec<u8>>> {
        self.overlay.get_merged_blob(self.base, namespace, key)
    }

    fn list_blob_keys_prefix(&self, namespace: &str, prefix: &str) -> Result<Vec<String>> {
        let mut keys: BTreeSet<String> = self
            .base
            .list_blob_keys_prefix(namespace, prefix)?
            .into_iter()
            .collect();
        for ((k_ns, k), val) in self
            .overlay
            .blobs
            .range((namespace.to_string(), prefix.to_string())..)
            .take_while(|((k_ns, k), _)| k_ns == namespace && k.starts_with(prefix))
        {
            debug_assert_eq!(k_ns, namespace);
            match val {
                Some(_) => {
                    keys.insert(k.clone());
                }
                None => {
                    keys.remove(k);
                }
            }
        }
        Ok(keys.into_iter().collect())
    }

    fn read_events(&self) -> Result<Vec<MemoryStoreEvent>> {
        let mut out = self.base.read_events()?;
        if !self.overlay.deleted_event_ids.is_empty() {
            out.retain(|ev| !self.overlay.deleted_event_ids.contains(&ev.event_id));
        }
        out.extend(self.overlay.events.iter().cloned());
        Ok(out)
    }

    fn export_snapshot(&self) -> Result<StoreSnapshot> {
        let mut snap = self.base.export_snapshot()?;
        for ((ns, k), val) in &self.overlay.json {
            match val {
                Some(v) => {
                    snap.json
                        .entry(ns.clone())
                        .or_default()
                        .insert(k.clone(), v.clone());
                }
                None => {
                    if let Some(map) = snap.json.get_mut(ns) {
                        map.remove(k);
                        if map.is_empty() {
                            snap.json.remove(ns);
                        }
                    }
                }
            }
        }
        for ((ns, k), val) in &self.overlay.blobs {
            match val {
                Some(b) => {
                    snap.blobs
                        .entry(ns.clone())
                        .or_default()
                        .insert(k.clone(), b.clone());
                }
                None => {
                    if let Some(map) = snap.blobs.get_mut(ns) {
                        map.remove(k);
                        if map.is_empty() {
                            snap.blobs.remove(ns);
                        }
                    }
                }
            }
        }
        if !self.overlay.deleted_event_ids.is_empty() {
            snap.events
                .retain(|ev| !self.overlay.deleted_event_ids.contains(&ev.event_id));
        }
        snap.events.extend(self.overlay.events.iter().cloned());
        Ok(snap)
    }

    fn generation(&self) -> Result<u64> {
        Ok(self.base_generation)
    }
}
