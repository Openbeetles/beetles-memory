//! Clean procedural selection, intake, and agent tool experience repository over `MemoryStorage`.
//!
//! Zero legacy store imports. `signer` compiles on both `target-esp` and standard targets.

pub(crate) mod signer;

#[allow(unused_imports)]
pub(crate) use signer::{
    authority_key, ProceduralSelectionAuthority, ProceduralSelectionSigner,
    NAMESPACE as SELECTION_AUTHORITY_NAMESPACE,
};

#[cfg(not(feature = "target-esp"))]
pub(crate) mod completion;
#[cfg(not(feature = "target-esp"))]
pub(crate) mod control_cascades;
#[cfg(not(feature = "target-esp"))]
pub(crate) mod discovery;
#[cfg(not(feature = "target-esp"))]
pub(crate) mod experience;
#[cfg(not(feature = "target-esp"))]
pub(crate) mod experience_graph;
#[cfg(not(feature = "target-esp"))]
pub(crate) mod feedback_common;
#[cfg(not(feature = "target-esp"))]
pub(crate) mod job_lifecycle;
#[cfg(not(feature = "target-esp"))]
pub(crate) mod method_promotion;
#[cfg(not(feature = "target-esp"))]
pub(crate) mod method_reconciliation;
#[cfg(not(feature = "target-esp"))]
pub(crate) mod method_state;
#[cfg(not(feature = "target-esp"))]
pub(crate) mod producer;
#[cfg(not(feature = "target-esp"))]
pub(crate) mod reconciliation;
#[cfg(not(feature = "target-esp"))]
pub(crate) mod reconciliation_support;
#[cfg(not(feature = "target-esp"))]
pub(crate) mod runtime_skill_control;
#[cfg(not(feature = "target-esp"))]
pub(crate) mod runtime_skill_withdrawal;
#[cfg(not(feature = "target-esp"))]
pub(crate) mod selection;
#[cfg(not(feature = "target-esp"))]
pub(crate) mod source_dependents;
#[cfg(not(feature = "target-esp"))]
pub(crate) mod source_dependents_verify;
#[cfg(not(feature = "target-esp"))]
pub(crate) mod source_withdrawal;
#[cfg(not(feature = "target-esp"))]
pub(crate) mod verify;
#[cfg(not(feature = "target-esp"))]
pub(crate) mod verify_runtime_sources;

#[cfg(all(test, not(feature = "target-esp")))]
mod feedback_core_tests;
#[cfg(all(test, not(feature = "target-esp")))]
mod method_and_reconciliation_tests;
#[cfg(all(test, not(feature = "target-esp")))]
mod selection_and_experience_tests;
#[cfg(all(test, not(feature = "target-esp")))]
mod withdrawal_and_verify_tests;

#[cfg(not(feature = "target-esp"))]
mod standard {
    use std::collections::BTreeMap;

    use bm_core::{Error, Result};
    use serde::de::DeserializeOwned;
    use serde::Serialize;
    use serde_json::Value;

    use crate::storage::backend::StorageSnapshot;
    use crate::storage::types::{Mutation, Precondition};
    use crate::storage::MemoryStorage;

    #[allow(unused_imports)]
    pub(crate) use crate::runtime::governance_store::digest::merge_preconditions_with_stage;
    #[allow(unused_imports)]
    pub(crate) use crate::runtime::recall_store::procedural_receipts::digest_serialized;
    #[allow(unused_imports)]
    pub(crate) use crate::runtime::recall_store::{
        current_unix_secs, AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE,
        AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE, AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE,
        PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE, PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
        PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE, PROCEDURAL_PRODUCER_BINDING_NAMESPACE,
        PROCEDURAL_PRODUCER_HEAD_NAMESPACE, PROCEDURAL_SOURCE_DEPENDENTS_NAMESPACE,
        PROCEDURAL_SUBJECT_INITIALIZATION_NAMESPACE, PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
        RUNTIME_SKILL_RECORD_NAMESPACE, RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
    };
    #[allow(unused_imports)]
    pub(crate) use crate::storage::schema::{
        CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, PROCEDURAL_SELECTION_AUTHORITY_NAMESPACE,
    };

    /// Domain repository for procedural selection authorities, intake verification,
    /// and agent tool experience commits over `MemoryStorage`.
    #[derive(Clone)]
    pub(crate) struct ProceduralStore {
        storage: MemoryStorage,
    }

    impl ProceduralStore {
        pub(crate) fn new(storage: MemoryStorage) -> Self {
            Self { storage }
        }

        pub(crate) fn storage(&self) -> &MemoryStorage {
            &self.storage
        }
    }

    pub(super) fn encode<T: Serialize>(value: &T, stage: &'static str) -> Result<Value> {
        bm_core::compact_runtime::json::to_value(value)
            .map_err(|error| Error::config(stage, error.to_string()))
    }

    pub(super) fn decode<T: DeserializeOwned>(value: &Value, stage: &'static str) -> Result<T> {
        bm_core::compact_runtime::json::from_value_ref(value)
            .map_err(|error| Error::config(stage, error.to_string()))
    }

    pub(super) fn json_exact_or_absent<T: Serialize>(
        namespace: &str,
        key: &str,
        before: Option<&T>,
        stage: &'static str,
    ) -> Result<Precondition> {
        match before {
            Some(value) => Ok(Precondition::JsonExact {
                namespace: namespace.to_string(),
                key: key.to_string(),
                expected: encode(value, stage)?,
            }),
            None => Ok(Precondition::JsonAbsent {
                namespace: namespace.to_string(),
                key: key.to_string(),
            }),
        }
    }

    pub(super) fn put_json(namespace: &str, key: &str, value: Value) -> Mutation {
        Mutation::PutJson {
            namespace: namespace.to_string(),
            key: key.to_string(),
            value,
        }
    }

    pub(super) fn overlay_get(
        snap: &dyn StorageSnapshot,
        overlay: &BTreeMap<(String, String), Option<Value>>,
        namespace: &str,
        key: &str,
    ) -> Result<Option<Value>> {
        if let Some(entry) = overlay.get(&(namespace.to_string(), key.to_string())) {
            return Ok(entry.clone());
        }
        snap.get_json(namespace, key)
    }

    pub(super) fn overlay_list_namespace(
        snap: &dyn StorageSnapshot,
        overlay: &BTreeMap<(String, String), Option<Value>>,
        namespace: &str,
    ) -> Result<BTreeMap<String, Value>> {
        let mut rows: BTreeMap<String, Value> =
            snap.list_json_prefix(namespace, "")?.into_iter().collect();
        for ((ns, key), entry) in overlay {
            if ns != namespace {
                continue;
            }
            match entry {
                Some(value) => {
                    rows.insert(key.clone(), value.clone());
                }
                None => {
                    rows.remove(key);
                }
            }
        }
        Ok(rows)
    }

    pub(super) fn build_json_overlay(
        mutations: &[Mutation],
    ) -> BTreeMap<(String, String), Option<Value>> {
        let mut overlay = BTreeMap::new();
        for mutation in mutations {
            match mutation {
                Mutation::PutJson {
                    namespace,
                    key,
                    value,
                } => {
                    overlay.insert((namespace.clone(), key.clone()), Some(value.clone()));
                }
                Mutation::DeleteJson { namespace, key }
                | Mutation::DeleteJsonIfPresent { namespace, key } => {
                    overlay.insert((namespace.clone(), key.clone()), None);
                }
                Mutation::PutBlob { .. }
                | Mutation::DeleteBlob { .. }
                | Mutation::DeleteBlobIfPresent { .. }
                | Mutation::AppendEvent(_)
                | Mutation::DeleteEventIfPresent { .. } => {}
            }
        }
        overlay
    }
}

#[cfg(not(feature = "target-esp"))]
pub(crate) use standard::*;
