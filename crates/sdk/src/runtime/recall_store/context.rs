//! Point-in-time `RecallReadContext` operating over one `&dyn StorageSnapshot`.
//!
//! Enforces per-batch read capacity budgets, transient non-leaking observations,
//! catalog checkpointing, O(log N) archive catalog queries, and same-snapshot Soul reads.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use bm_core::budget::RuntimeBudgetReport;
use bm_core::memory::{
    long_term_version_scope_manifest_key, validate_long_term_scope_manifest_root,
    GovernedMemoryOwnerRef, GovernedOwnerRevisionRef, LongTermMemoryVersionScopeManifest,
    PremiseTypedSource, SubjectSoulReadRequestV1,
};
use bm_core::skills::{AgentToolExperienceOwningScopeV1, RuntimeSkillOwningScope};
use bm_core::{Error, Result};
use serde::de::DeserializeOwned;

use crate::runtime::soul_store::read::SubjectSoulVerifiedStoreRead;
use crate::runtime::soul_store::read_snapshot::read_subject_soul_in_snapshot;
use crate::runtime::soul_store::SubjectSoulStoreFailure;
use crate::storage::backend::StorageSnapshot;
use crate::storage::config::{budget_error, StoreCapacityBudget};
use crate::storage::MemoryStorage;

use super::index::{decode_typed_recall_index, TypedRecallIndex};
use super::long_term::{MaterializedLongTermOwnerClosure, MaterializedRuntimeSkillScopeClosure};
use super::procedural::MaterializedAgentToolExperienceScopeClosure;
use super::view::{MaterializedArchiveCatalog, RecallReadView};
use super::{current_unix_secs, RecallReadMetrics, LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE};

pub(crate) type RecallJsonRead = ((String, String), Option<serde_json::Value>);

pub(crate) struct RecallReadContext<'a> {
    storage: &'a MemoryStorage,
    pub(super) snap: &'a dyn StorageSnapshot,
    capacity: StoreCapacityBudget,
    finalized: bool,
    catalog_mode: bool,
    pub(super) catalog_scope_root: Option<(
        String,
        String,
        Option<Arc<LongTermMemoryVersionScopeManifest>>,
    )>,
    catalog_completed: RecallReadMetrics,
    catalog_batch_digests: Vec<String>,
    batch_bytes: usize,
    pub(super) archive_catalog: Option<MaterializedArchiveCatalog>,
    pub(super) json_cache: BTreeMap<(String, String), Option<serde_json::Value>>,
    pub(super) blob_cache: BTreeMap<(String, String), Option<Vec<u8>>>,
    pub(super) json_observations: BTreeMap<(String, String), Option<serde_json::Value>>,
    pub(super) blob_observations: BTreeMap<(String, String), Option<Vec<u8>>>,
    pub(super) long_term_scope_roots:
        BTreeMap<(String, String), Option<Arc<LongTermMemoryVersionScopeManifest>>>,
    pub(super) long_term_owner_closures:
        BTreeMap<GovernedMemoryOwnerRef, MaterializedLongTermOwnerClosure>,
    pub(super) runtime_skill_scope_closures:
        BTreeMap<(String, RuntimeSkillOwningScope), MaterializedRuntimeSkillScopeClosure>,
    pub(super) agent_tool_experience_scope_closures: BTreeMap<
        (String, AgentToolExperienceOwningScopeV1),
        MaterializedAgentToolExperienceScopeClosure,
    >,
    pub(super) runtime_skill_premise_evidence: BTreeMap<GovernedOwnerRevisionRef, bool>,
    pub(super) runtime_skill_task_evidence:
        BTreeMap<(PremiseTypedSource, String), (String, String, String)>,
    pub(super) facet_ranked_long_term_owners: Vec<GovernedMemoryOwnerRef>,
    pub(super) budget_deferred_graph_index_keys: BTreeSet<String>,
}

impl<'a> RecallReadContext<'a> {
    pub(crate) fn new(
        storage: &'a MemoryStorage,
        snap: &'a dyn StorageSnapshot,
        capacity: StoreCapacityBudget,
    ) -> Self {
        Self {
            storage,
            snap,
            capacity,
            finalized: false,
            catalog_mode: false,
            catalog_scope_root: None,
            catalog_completed: RecallReadMetrics::default(),
            catalog_batch_digests: Vec::new(),
            batch_bytes: 0,
            archive_catalog: None,
            json_cache: BTreeMap::new(),
            blob_cache: BTreeMap::new(),
            json_observations: BTreeMap::new(),
            blob_observations: BTreeMap::new(),
            long_term_scope_roots: BTreeMap::new(),
            long_term_owner_closures: BTreeMap::new(),
            runtime_skill_scope_closures: BTreeMap::new(),
            agent_tool_experience_scope_closures: BTreeMap::new(),
            runtime_skill_premise_evidence: BTreeMap::new(),
            runtime_skill_task_evidence: BTreeMap::new(),
            facet_ranked_long_term_owners: Vec::new(),
            budget_deferred_graph_index_keys: BTreeSet::new(),
        }
    }

    pub(crate) fn new_catalog(
        storage: &'a MemoryStorage,
        snap: &'a dyn StorageSnapshot,
        capacity: StoreCapacityBudget,
    ) -> Self {
        let mut ctx = Self::new(storage, snap, capacity);
        ctx.catalog_mode = true;
        ctx
    }

    pub(crate) fn snapshot(&self) -> &'a dyn StorageSnapshot {
        self.snap
    }

    pub(crate) fn pin_long_term_catalog_scope_root(
        &mut self,
        memory_space_id: &str,
    ) -> Result<Option<LongTermMemoryVersionScopeManifest>> {
        if !self.catalog_mode || self.catalog_scope_root.is_some() {
            return Err(Error::config(
                "long_term_catalog_read",
                "catalog scope root must be pinned exactly once in catalog mode",
            ));
        }
        let key = long_term_version_scope_manifest_key(memory_space_id, memory_space_id)?;
        let root = self.read_json::<LongTermMemoryVersionScopeManifest>(
            LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE,
            &key,
        )?;
        if let Some(root) = root.as_ref() {
            validate_long_term_scope_root_shape(root, &key, memory_space_id, memory_space_id)?;
        }
        self.catalog_scope_root = Some((
            memory_space_id.to_string(),
            memory_space_id.to_string(),
            root.clone().map(Arc::new),
        ));
        Ok(root)
    }

    /// Finish one bounded catalog batch while keeping the underlying snapshot open.
    /// Only the pinned scope root survives across checkpoints.
    pub(crate) fn checkpoint_catalog_batch(&mut self) -> Result<()> {
        if !self.catalog_mode {
            return Err(Error::config(
                "long_term_catalog_read",
                "catalog checkpoint requires catalog mode",
            ));
        }
        self.ensure_not_finalized()?;
        let batch = self.observed_read_metrics()?;
        self.catalog_completed = self
            .catalog_completed
            .checked_add(batch, "long_term_catalog_read")?;
        let batch_digest = self.hash_current_batch_digest()?;
        self.catalog_batch_digests.push(batch_digest);
        self.batch_bytes = 0;
        self.json_cache.clear();
        self.blob_cache.clear();
        self.json_observations.clear();
        self.blob_observations.clear();
        self.long_term_scope_roots.clear();
        self.long_term_owner_closures.clear();
        self.facet_ranked_long_term_owners.clear();
        self.budget_deferred_graph_index_keys.clear();
        Ok(())
    }

    fn ensure_not_finalized(&self) -> Result<()> {
        if self.finalized {
            return Err(Error::config(
                "recall_immutable_read_session",
                "immutable read attempted after session was finalized",
            ));
        }
        Ok(())
    }

    fn charge_entry_and_bytes(&mut self, bytes: usize) -> Result<()> {
        let entries = self
            .json_observations
            .len()
            .checked_add(self.blob_observations.len())
            .ok_or_else(|| {
                Error::config("recall_immutable_read_session", "entry count overflow")
            })?;
        if entries > self.capacity.kv_max_entries {
            return Err(budget_error(format!(
                "recall session entry count {} exceeds {}",
                entries, self.capacity.kv_max_entries
            )));
        }
        self.batch_bytes = self
            .batch_bytes
            .checked_add(bytes)
            .ok_or_else(|| budget_error("recall session byte counter overflow"))?;
        if self.batch_bytes > self.capacity.snapshot_max_bytes {
            return Err(budget_error(format!(
                "recall session bytes {} exceed {}",
                self.batch_bytes, self.capacity.snapshot_max_bytes
            )));
        }
        Ok(())
    }

    fn record_json_observation(
        &mut self,
        address: (String, String),
        value: Option<serde_json::Value>,
    ) -> Result<()> {
        let bytes = match value.as_ref() {
            Some(v) => bm_core::compact_runtime::json::to_vec(v)
                .map_err(|e| Error::config("recall_immutable_read_session", e.to_string()))?
                .len(),
            None => 0,
        };
        if self.json_observations.insert(address, value).is_some() {
            return Err(Error::config(
                "recall_immutable_read_session",
                "duplicate JSON observation in recall session",
            ));
        }
        self.charge_entry_and_bytes(bytes)
    }

    fn record_blob_observation(
        &mut self,
        address: (String, String),
        value: Option<Vec<u8>>,
    ) -> Result<()> {
        let bytes = value.as_ref().map_or(0, Vec::len);
        if bytes > self.capacity.blob_max_bytes {
            return Err(budget_error(format!(
                "recall blob bytes {} exceed {}",
                bytes, self.capacity.blob_max_bytes
            )));
        }
        if self.blob_observations.insert(address, value).is_some() {
            return Err(Error::config(
                "recall_immutable_read_session",
                "duplicate blob observation in recall session",
            ));
        }
        self.charge_entry_and_bytes(bytes)
    }

    pub(crate) fn observed_read_metrics(&self) -> Result<RecallReadMetrics> {
        let json_doc_count = self
            .json_observations
            .values()
            .filter(|v| v.is_some())
            .count();
        let blob_count = self
            .blob_observations
            .values()
            .filter(|v| v.is_some())
            .count();
        let entry_count = self
            .json_observations
            .len()
            .checked_add(self.blob_observations.len())
            .ok_or_else(|| {
                Error::config("recall_immutable_read_session", "read-set count overflow")
            })?;
        let json_bytes = self
            .json_observations
            .values()
            .filter_map(Option::as_ref)
            .try_fold(0usize, |total, value| {
                let bytes = bm_core::compact_runtime::json::to_vec(value).map_err(|error| {
                    Error::config("recall_immutable_read_session", error.to_string())
                })?;
                total.checked_add(bytes.len()).ok_or_else(|| {
                    Error::config("recall_immutable_read_session", "JSON byte count overflow")
                })
            })?;
        let blob_bytes = self
            .blob_observations
            .values()
            .filter_map(Option::as_ref)
            .try_fold(0usize, |total, value| {
                total.checked_add(value.len()).ok_or_else(|| {
                    Error::config("recall_immutable_read_session", "blob byte count overflow")
                })
            })?;
        Ok(RecallReadMetrics {
            json_doc_count,
            blob_count,
            entry_count,
            json_bytes,
            blob_bytes,
        })
    }

    pub(crate) fn read_json_value(
        &mut self,
        namespace: &str,
        key: &str,
    ) -> Result<Option<serde_json::Value>> {
        self.ensure_not_finalized()?;
        let address = (namespace.to_string(), key.to_string());
        if let Some(value) = self
            .json_cache
            .get(&address)
            .or_else(|| self.json_observations.get(&address))
        {
            return Ok(value.clone());
        }
        let value = self.snap.get_json(namespace, key)?;
        self.record_json_observation(address.clone(), value.clone())?;
        self.json_cache.insert(address, value.clone());
        Ok(value)
    }

    pub(crate) fn read_json_values(
        &mut self,
        addresses: &[(String, String)],
    ) -> Result<Vec<RecallJsonRead>> {
        self.ensure_not_finalized()?;
        let mut unique = BTreeSet::new();
        let addresses = addresses
            .iter()
            .filter(|a| unique.insert((*a).clone()))
            .cloned()
            .collect::<Vec<_>>();
        let mut by_ns: BTreeMap<&str, Vec<String>> = BTreeMap::new();
        for (ns, key) in &addresses {
            let addr = (ns.clone(), key.clone());
            if !self.json_cache.contains_key(&addr) && !self.json_observations.contains_key(&addr) {
                by_ns.entry(ns.as_str()).or_default().push(key.clone());
            }
        }
        for (ns, keys) in by_ns {
            let mut found = self.snap.get_json_batch(ns, &keys)?;
            for key in keys {
                let value = found.remove(&key);
                let addr = (ns.to_string(), key);
                self.record_json_observation(addr.clone(), value.clone())?;
                self.json_cache.insert(addr, value);
            }
        }
        Ok(addresses
            .into_iter()
            .map(|address| {
                let value = self
                    .json_cache
                    .get(&address)
                    .or_else(|| self.json_observations.get(&address))
                    .cloned()
                    .unwrap_or(None);
                (address, value)
            })
            .collect())
    }

    /// Reads JSON values into `json_observations` (for accounting and snapshot dedup)
    /// without inserting them into `json_cache` so they never leak into `RecallReadView`
    /// or `json_preconditions()`.
    pub(crate) fn read_json_values_transient(
        &mut self,
        addresses: &[(String, String)],
    ) -> Result<Vec<RecallJsonRead>> {
        self.ensure_not_finalized()?;
        let mut unique = BTreeSet::new();
        let addresses = addresses
            .iter()
            .filter(|a| unique.insert((*a).clone()))
            .cloned()
            .collect::<Vec<_>>();
        let mut by_ns: BTreeMap<&str, Vec<String>> = BTreeMap::new();
        for (ns, key) in &addresses {
            let addr = (ns.clone(), key.clone());
            if !self.json_cache.contains_key(&addr) && !self.json_observations.contains_key(&addr) {
                by_ns.entry(ns.as_str()).or_default().push(key.clone());
            }
        }
        for (ns, keys) in by_ns {
            let mut found = self.snap.get_json_batch(ns, &keys)?;
            for key in keys {
                let value = found.remove(&key);
                self.record_json_observation((ns.to_string(), key), value)?;
            }
        }
        Ok(addresses
            .into_iter()
            .map(|address| {
                let value = self
                    .json_cache
                    .get(&address)
                    .or_else(|| self.json_observations.get(&address))
                    .cloned()
                    .unwrap_or(None);
                (address, value)
            })
            .collect())
    }

    pub(crate) fn read_json<T: DeserializeOwned>(
        &mut self,
        namespace: &str,
        key: &str,
    ) -> Result<Option<T>> {
        self.read_json_value(namespace, key)?
            .map(|value| {
                bm_core::compact_runtime::json::from_value(value).map_err(|_| {
                    Error::config_code("recall_immutable_read_decode", "invalid_typed_document")
                })
            })
            .transpose()
    }

    pub(crate) fn read_typed_index<T: TypedRecallIndex>(
        &mut self,
        physical_key: &str,
    ) -> Result<Option<T>> {
        self.read_json_value(T::NAMESPACE, physical_key)?
            .map(|value| decode_typed_recall_index::<T>(physical_key, value))
            .transpose()
    }

    pub(crate) fn read_blob(&mut self, namespace: &str, key: &str) -> Result<Option<Vec<u8>>> {
        self.ensure_not_finalized()?;
        let address = (namespace.to_string(), key.to_string());
        if let Some(value) = self.blob_cache.get(&address) {
            return Ok(value.clone());
        }
        let value = self.snap.get_blob(namespace, key)?;
        self.record_blob_observation(address.clone(), value.clone())?;
        self.blob_cache.insert(address, value.clone());
        Ok(value)
    }

    pub(crate) fn cached_json<T: DeserializeOwned>(
        &self,
        namespace: &str,
        key: &str,
    ) -> Result<Option<T>> {
        self.json_cache
            .get(&(namespace.to_string(), key.to_string()))
            .and_then(Option::as_ref)
            .cloned()
            .map(|value| {
                bm_core::compact_runtime::json::from_value(value).map_err(|error| {
                    Error::config(
                        "recall_immutable_read_session",
                        format!("invalid cached typed JSON at {namespace}/{key}: {error}"),
                    )
                })
            })
            .transpose()
    }

    pub(crate) fn cached_json_docs<T: DeserializeOwned>(&self, namespace: &str) -> Result<Vec<T>> {
        self.json_cache
            .iter()
            .filter_map(|((ns, _), value)| (ns == namespace).then_some(value.as_ref()).flatten())
            .cloned()
            .map(|value| {
                bm_core::compact_runtime::json::from_value(value).map_err(|error| {
                    Error::config("recall_immutable_read_session", error.to_string())
                })
            })
            .collect()
    }

    pub(crate) fn read_verified_subject_soul(
        &mut self,
        memory_space_id: &str,
        soul_id: &str,
        request: &SubjectSoulReadRequestV1,
        runtime_budget: &RuntimeBudgetReport,
    ) -> std::result::Result<SubjectSoulVerifiedStoreRead, SubjectSoulStoreFailure> {
        self.read_verified_subject_soul_with_relationship(
            memory_space_id,
            soul_id,
            request,
            None,
            runtime_budget,
        )
    }

    pub(crate) fn read_verified_subject_soul_with_relationship(
        &mut self,
        memory_space_id: &str,
        soul_id: &str,
        request: &SubjectSoulReadRequestV1,
        relationship_id: Option<&str>,
        runtime_budget: &RuntimeBudgetReport,
    ) -> std::result::Result<SubjectSoulVerifiedStoreRead, SubjectSoulStoreFailure> {
        self.ensure_not_finalized()
            .map_err(SubjectSoulStoreFailure::from_store)?;
        runtime_budget
            .validate_for_admission(current_unix_secs())
            .map_err(SubjectSoulStoreFailure::from_store)?;
        read_subject_soul_in_snapshot(
            self.storage,
            self.snap,
            memory_space_id,
            soul_id,
            request,
            relationship_id,
        )
    }

    pub(crate) fn materialized_long_term_owner_count(&self) -> usize {
        self.long_term_owner_closures.len()
    }

    pub(crate) fn has_materialized_long_term_owner(
        &self,
        owner_ref: &GovernedMemoryOwnerRef,
    ) -> bool {
        self.long_term_owner_closures.contains_key(owner_ref)
    }

    pub(crate) fn is_materialized_long_term_dependency_head(
        &self,
        owner_ref: &GovernedMemoryOwnerRef,
    ) -> bool {
        self.long_term_owner_closures.values().any(|closure| {
            closure
                .dependency_heads
                .iter()
                .any(|head| &head.owner_ref == owner_ref)
        })
    }

    pub(crate) fn materialized_long_term_owner_refs(&self) -> Vec<GovernedMemoryOwnerRef> {
        self.long_term_owner_closures.keys().cloned().collect()
    }

    pub(crate) fn extend_facet_ranked_long_term_owners(
        &mut self,
        owners: &[GovernedMemoryOwnerRef],
    ) {
        self.facet_ranked_long_term_owners
            .extend(owners.iter().cloned());
    }

    pub(crate) fn facet_ranked_long_term_owners(&self) -> &[GovernedMemoryOwnerRef] {
        &self.facet_ranked_long_term_owners
    }

    pub(crate) fn defer_graph_index_key(&mut self, index_key: String) {
        self.budget_deferred_graph_index_keys.insert(index_key);
    }

    fn hash_current_batch_digest(&self) -> Result<String> {
        use sha2::{Digest, Sha256};

        let mut hasher = Sha256::new();
        hasher.update(b"bm/recall-read-batch/1\0");
        let mut hash_json_map = |tag: &[u8],
                                 map: &BTreeMap<(String, String), Option<serde_json::Value>>|
         -> Result<()> {
            hasher.update(tag);
            hasher.update((map.len() as u64).to_le_bytes());
            for ((ns, key), val) in map {
                hasher.update((ns.len() as u64).to_le_bytes());
                hasher.update(ns.as_bytes());
                hasher.update((key.len() as u64).to_le_bytes());
                hasher.update(key.as_bytes());
                match val {
                    Some(v) => {
                        let raw = bm_core::compact_runtime::json::to_vec(v).map_err(|e| {
                            Error::config("recall_immutable_read_session", e.to_string())
                        })?;
                        hasher.update([1u8]);
                        hasher.update((raw.len() as u64).to_le_bytes());
                        hasher.update(&raw);
                    }
                    None => hasher.update([0u8]),
                }
            }
            Ok(())
        };
        hash_json_map(b"json_cache\0", &self.json_cache)?;
        hash_json_map(b"json_obs\0", &self.json_observations)?;
        let mut hash_blob_map = |tag: &[u8], map: &BTreeMap<(String, String), Option<Vec<u8>>>| {
            hasher.update(tag);
            hasher.update((map.len() as u64).to_le_bytes());
            for ((ns, key), val) in map {
                hasher.update((ns.len() as u64).to_le_bytes());
                hasher.update(ns.as_bytes());
                hasher.update((key.len() as u64).to_le_bytes());
                hasher.update(key.as_bytes());
                match val {
                    Some(bytes) => {
                        hasher.update([1u8]);
                        hasher.update(crate::storage::backend::sha256_bytes(bytes));
                    }
                    None => hasher.update([0u8]),
                }
            }
        };
        hash_blob_map(b"blob_cache\0", &self.blob_cache);
        hash_blob_map(b"blob_obs\0", &self.blob_observations);
        Ok(format!("{:x}", hasher.finalize()))
    }

    pub(crate) fn compute_session_receipt_fields(&mut self) -> Result<(String, u64, bool)> {
        use sha2::{Digest, Sha256};

        self.ensure_not_finalized()?;
        let final_batch = self.hash_current_batch_digest()?;
        let mut hasher = Sha256::new();
        hasher.update(b"bm/recall-read-receipt/1\0");
        hasher.update(self.snap.generation()?.to_le_bytes());
        hasher.update((self.catalog_batch_digests.len() as u64).to_le_bytes());
        for digest in &self.catalog_batch_digests {
            hasher.update(digest.as_bytes());
        }
        hasher.update(final_batch.as_bytes());
        // Recall read sessions never read bm_events (event_count == 0; zero O(N) full-table scan).
        Ok((format!("{:x}", hasher.finalize()), 0, true))
    }

    pub(crate) fn take_materialized_view(&mut self) -> RecallReadView {
        RecallReadView::from_context_parts(
            self.archive_catalog.take(),
            std::mem::take(&mut self.json_cache),
            std::mem::take(&mut self.blob_cache),
            std::mem::take(&mut self.long_term_owner_closures),
            std::mem::take(&mut self.runtime_skill_scope_closures),
            std::mem::take(&mut self.agent_tool_experience_scope_closures),
            std::mem::take(&mut self.runtime_skill_premise_evidence),
            std::mem::take(&mut self.runtime_skill_task_evidence),
            std::mem::take(&mut self.budget_deferred_graph_index_keys),
        )
    }

    pub(crate) fn finish(mut self) -> Result<RecallReadMetrics> {
        self.finalized = true;
        let current = self.observed_read_metrics()?;
        self.catalog_completed
            .checked_add(current, "recall_immutable_read_session")
    }

    #[cfg(test)]
    pub(crate) fn cached_address_counts(&self) -> (usize, usize) {
        (self.json_cache.len(), self.blob_cache.len())
    }
}

pub(crate) fn validate_long_term_scope_root_shape(
    root: &LongTermMemoryVersionScopeManifest,
    expected_key: &str,
    memory_space_id: &str,
    factual_owner_id: &str,
) -> Result<()> {
    if root.physical_key != expected_key
        || validate_long_term_scope_manifest_root(root, memory_space_id, factual_owner_id).is_err()
    {
        return Err(Error::config(
            "recall_long_term_owner_closure",
            "long-term scope root shape, counts, order, or digest is invalid",
        ));
    }
    Ok(())
}

impl crate::store::sharing::recall::Reader for RecallReadContext<'_> {
    fn index(&mut self, key: &str) -> Result<Option<crate::store::sharing::recall::Index>> {
        use crate::runtime::subject_authority_store::decode_share_index;
        use crate::storage::schema::SUBJECT_AUTHORITY_NAMESPACE;
        self.read_json_value(SUBJECT_AUTHORITY_NAMESPACE, key)?
            .map(|value| decode_share_index(key, &value))
            .transpose()
    }

    fn journal(&mut self, key: &str) -> Result<Option<crate::store::sharing::Journal>> {
        use crate::runtime::subject_authority_store::decode_share_journal;
        use crate::storage::schema::SUBJECT_AUTHORITY_NAMESPACE;
        self.read_json_value(SUBJECT_AUTHORITY_NAMESPACE, key)?
            .map(|value| decode_share_journal(key, &value))
            .transpose()
    }

    fn turn(
        &mut self,
        source: &crate::store::sharing::Source,
    ) -> Result<Option<Box<bm_core::memory::TranscriptTurnRecord>>> {
        use crate::storage::schema::{
            CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE, CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE,
            CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
        };
        use bm_core::memory::{
            project_settled_turn_record, TranscriptItemRecord, TranscriptTurnHeader,
        };
        let invalid = || Error::config_code("subject_authority_store", "invalid_authority_record");
        let key = TranscriptTurnHeader::storage_key_for(
            &source.key,
            &source.sender.agent.owner_component(),
            &source.turn_id,
        );
        let Some(raw_header) =
            self.read_json_value(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &key)?
        else {
            return Ok(None);
        };
        let header: TranscriptTurnHeader =
            bm_core::compact_runtime::json::from_value(raw_header).map_err(|_| invalid())?;
        if header.turn_phase.is_open() {
            return Ok(None);
        }
        let mut items = Vec::new();
        if header.item_count > 0 && header.first_item_seq <= header.last_item_seq {
            for seq in header.first_item_seq..=header.last_item_seq {
                let item_key = TranscriptItemRecord::storage_key_for(
                    &header.key,
                    &header.mounted_subject_id,
                    seq,
                );
                let Some(val) =
                    self.read_json_value(CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE, &item_key)?
                else {
                    continue;
                };
                let item: TranscriptItemRecord =
                    bm_core::compact_runtime::json::from_value(val).map_err(|_| invalid())?;
                if item.turn_id == header.turn_id {
                    items.push(item);
                }
            }
            items.sort_by_key(|item| item.item_seq);
        }
        let record = project_settled_turn_record(&header, &items, |blob_key| {
            self.read_blob(CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE, blob_key)
        })
        .map_err(|_| invalid())?;
        Ok(Some(Box::new(record)))
    }
}
