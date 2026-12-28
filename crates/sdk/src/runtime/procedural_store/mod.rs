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

        pub(crate) fn read_job(
            &self,
            job_id: &str,
        ) -> Result<Option<bm_core::memory::ProceduralFeedbackJobV2>> {
            self.storage
                .with_snapshot(|snap| super::feedback_common::read_job_in_snapshot(snap, job_id))
        }

        pub(crate) fn read_scope_index(
            &self,
            scope_index_key: &str,
        ) -> Result<Option<bm_core::memory::ProceduralFeedbackScopeIndexV2>> {
            self.storage.with_snapshot(|snap| {
                super::feedback_common::read_scope_index_in_snapshot(snap, scope_index_key)
            })
        }

        pub(crate) fn read_verified_producer(
            &self,
            reference: &bm_core::memory::ProceduralProducerRevisionRefV1,
        ) -> Result<crate::runtime::recall_store::procedural_semantic::VerifiedProceduralProducer>
        {
            self.storage.with_snapshot(|snap| {
                super::producer::read_verified_producer_in_snapshot(snap, reference)
            })
        }

        pub(crate) fn read_current_verified_producer(
            &self,
            scope: &bm_core::memory::ProceduralProducerScopeV1,
            binding_id: &str,
        ) -> Result<
            Option<crate::runtime::recall_store::procedural_semantic::VerifiedProceduralProducer>,
        > {
            self.storage.with_snapshot(|snap| {
                super::producer::read_current_verified_producer_in_snapshot(snap, scope, binding_id)
            })
        }

        pub(crate) fn read_authorized_procedural_evidence(
            &self,
            evidence: &bm_core::memory::PostTurnLearningEvidenceV3,
            scope: &bm_core::memory::ProceduralProducerScopeV1,
        ) -> Result<crate::runtime::recall_store::procedural_semantic::VerifiedProceduralProducer>
        {
            self.storage.with_snapshot(|snap| {
                super::producer::read_authorized_procedural_evidence_in_snapshot(
                    snap, evidence, scope,
                )
            })
        }

        #[allow(clippy::too_many_arguments)]
        pub(crate) fn method_application_preconditions(
            &self,
            job: &bm_core::memory::ProceduralFeedbackJobV2,
            mutations: &[Mutation],
            applied_owner_bindings: &[bm_core::memory::ProceduralAppliedOwnerBindingV1],
            existing_preconditions: &[Precondition],
            capacity: crate::storage::config::StoreCapacityBudget,
            completed_at: u64,
        ) -> Result<Vec<Precondition>> {
            self.storage.with_snapshot(|snap| {
                super::method_state::method_application_preconditions_in_snapshot(
                    snap,
                    job,
                    mutations,
                    applied_owner_bindings,
                    existing_preconditions,
                    capacity,
                    completed_at,
                )
            })
        }

        pub(crate) fn read_verified_source_dependents(
            &self,
            space: &str,
            owner: &bm_core::memory::GovernedMemoryOwnerRef,
            capacity: crate::storage::config::StoreCapacityBudget,
        ) -> Result<(
            Option<bm_core::memory::ProceduralSourceDependentsRootV1>,
            Vec<Precondition>,
        )> {
            self.storage.with_snapshot(|snap| {
                super::source_dependents_verify::read_verified_source_dependents_in_snapshot(
                    snap, space, owner, capacity,
                )
            })
        }

        pub(crate) fn read_method_adopted_materials(
            &self,
            turn: &bm_core::memory::TranscriptTurnRecord,
        ) -> Result<Vec<bm_core::skills::AgentToolExperienceRevisionMaterialV4>> {
            let stage = "method_adoption_material";
            self.storage.with_snapshot(|snap| {
                super::method_promotion::read_method_adopted_materials_for_record_with(
                    turn,
                    |namespace, key| {
                        snap.get_json(namespace, key)?.ok_or_else(|| {
                            Error::config(stage, "adopted method material is missing")
                        })
                    },
                )
            })
        }

        pub(crate) fn read_procedural_application_ledgers_with_runtime_budget(
            &self,
            runtime_budget: &bm_core::budget::RuntimeBudgetReport,
            keys: &[String],
        ) -> Result<Vec<(String, Value)>> {
            runtime_budget.validate_for_admission(current_unix_secs())?;
            let namespace = PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE;
            let stage = "procedural_application_ledger_read";
            let budget = runtime_budget.store_budget;
            if keys.len() > budget.kv_max_entries {
                return Err(crate::storage::config::budget_error(
                    "procedural ledger keys exceed request KV budget",
                ));
            }
            self.storage.with_snapshot(|snap| {
                let mut bytes = 0usize;
                let mut docs = Vec::with_capacity(keys.len());
                for key in keys {
                    let Some(value) = snap.get_json(namespace, key)? else {
                        continue;
                    };
                    if !value.is_object() {
                        return Err(Error::config(
                            stage,
                            format!("procedural ledger {key} must be a JSON object"),
                        ));
                    }
                    let encoded_len = bm_core::compact_runtime::json::to_vec(&value)
                        .map_err(|_| {
                            Error::config(stage, "procedural ledger serialization failed")
                        })?
                        .len();
                    bytes = bytes.checked_add(encoded_len).ok_or_else(|| {
                        crate::storage::config::budget_error(
                            "procedural ledger byte count overflow",
                        )
                    })?;
                    if bytes > budget.snapshot_max_bytes {
                        return Err(crate::storage::config::budget_error(
                            "procedural ledger bytes exceed request snapshot budget",
                        ));
                    }
                    docs.push((key.clone(), value));
                }
                Ok(docs)
            })
        }

        pub(crate) fn mounted_relationship(
            &self,
            job: &bm_core::memory::ProceduralFeedbackJobV2,
        ) -> Result<Option<String>> {
            let source = job.feedback_source()?;
            let key = bm_core::memory::ConversationKey::new(
                &source.identity.memory_space_id,
                &source.identity.channel_id,
                &source.identity.conversation_id,
            )?;
            let turn_key = bm_core::memory::TranscriptTurnHeader::storage_key_for(
                &key,
                &source.identity.mounted_subject_id,
                &source.identity.turn_id,
            );
            let stage = "post_turn_learning_source_fence";
            self.storage.with_snapshot(|snap| {
                let raw = snap
                    .get_json(
                        crate::storage::schema::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
                        &turn_key,
                    )?
                    .ok_or_else(|| {
                        Error::conflict(
                            stage,
                            "canonical source no longer authorizes the exact learning intent",
                        )
                    })?;
                let header: bm_core::memory::TranscriptTurnHeader = decode(&raw, stage)?;
                if !header.turn_phase.is_settled()
                    || header.key != key
                    || header.mounted_subject_id != source.identity.mounted_subject_id
                    || header.turn_id != source.identity.turn_id
                    || header.turn_seq != source.transcript_sequence
                    || !header.permits_post_turn_learning()
                    || bm_core::memory::post_turn_governance_turn_header_digest(&header)?
                        != source.transcript_digest
                    || header.learning_evidence.as_deref().is_none_or(|evidence| {
                        evidence.learning_evidence_digest != source.learning_evidence_digest
                            || evidence.memory_space_id != key.memory_space_id
                            || evidence.mounted_subject_id != source.identity.mounted_subject_id
                            || evidence.conversation_id != key.conversation_id
                            || evidence.turn_id != source.identity.turn_id
                    })
                {
                    return Err(Error::conflict(
                        stage,
                        "canonical source no longer authorizes the exact learning intent",
                    ));
                }
                if header.session_chat_id() != source.identity.chat_id {
                    return Err(Error::conflict(
                        stage,
                        "canonical source chat differs from the procedural learning intent",
                    ));
                }
                Ok(header.mounted_relationship_id)
            })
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

    #[cfg(feature = "sqlite-store")]
    pub(crate) fn map_sqlite_busy_error(error: Error) -> Error {
        if let Error::Storage {
            source: Some(ref src),
            ..
        } = error
        {
            if let Some(sql_err) = src.downcast_ref::<rusqlite::Error>() {
                if matches!(
                    sql_err.sqlite_error_code(),
                    Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked)
                ) {
                    return Error::config("store_transaction_busy", error.to_string());
                }
            }
        }
        error
    }

    #[cfg(not(feature = "sqlite-store"))]
    pub(crate) fn map_sqlite_busy_error(error: Error) -> Error {
        error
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
