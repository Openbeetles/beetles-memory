#![allow(unused_imports)]
#[cfg(not(feature = "target-esp"))]
mod decoded_image;
#[cfg(not(feature = "target-esp"))]
pub(crate) use self::decoded_image::DecodedTxImage;

#[cfg_attr(feature = "target-esp", path = "transaction/thick_plane_scope_esp.rs")]
mod thick_plane_scope;

pub use thick_plane_scope::read_governed_evidence_exact_in_session;

pub(crate) use thick_plane_scope::{
    scoped_long_term_addresses_from_facet_docs, validate_visual_archive_import_against_live,
};

#[cfg_attr(feature = "target-esp", path = "transaction/procedural_tx_gate_esp.rs")]
mod procedural_tx_gate;

pub(crate) use procedural_tx_gate::retained_feedback_transcript_keys;

#[cfg(not(feature = "target-esp"))]
use procedural_tx_gate::scoped_procedural_dependency_addresses;

#[allow(unused_imports)]
use bm_core::compact_runtime::CompactBTreeExt;

#[allow(unused_imports)]
use bm_core::compact_runtime::CompactSortExt;

use std::collections::{BTreeMap, BTreeSet};

use std::sync::Arc;

use bm_core::memory::{
    governed_evidence_source_ref_from_document, long_term_version_head_key,
    long_term_version_material_key, long_term_version_scope_manifest_key,
    memory_facet_manifest_key, memory_graph_scope_manifest_key,
    scoped_long_term_memory_storage_key, scoped_memory_facet_owner_storage_key,
    validate_governed_evidence_document, validate_governed_evidence_source_ref,
    GovernedEvidenceDocument, GovernedEvidenceSourceRef, GovernedMemoryOwnerPlane,
    LongTermMemoryHeadManifest, LongTermMemoryVersionMaterial, LongTermMemoryVersionScopeManifest,
    MemoryFacetIndexDoc, MemoryFacetIndexManifest, MemoryGraphScopeManifest,
    ProceduralFeedbackApplicationLedgerV3, ProceduralFeedbackJobV2, ProceduralFeedbackScopeIndexV2,
    RelationshipPortfolio, RelationshipTopology, TranscriptConversationAlias,
    TranscriptSearchNormalizerV1, TranscriptTurnRecord, LONG_TERM_CONTROL_REVISION_NAMESPACE,
    MEMORY_FACET_POSTING_NAMESPACE,
};

use bm_core::skills::{
    agent_tool_experience_head_key, agent_tool_experience_material_key,
    agent_tool_experience_scope_manifest_key, canonical_runtime_skill_owner_key,
    runtime_skill_scope_manifest_key, AgentToolExperienceHeadStateV3,
    AgentToolExperienceOwnerHeadV3, AgentToolExperienceOwningScopeV1,
    AgentToolExperienceRevisionMaterialV4, AgentToolExperienceScopeManifestV1,
    RuntimeSkillOwnerRecord, RuntimeSkillScopeManifest,
};

use bm_core::{Error, Result};

use serde_json::Value;

use sha2::{Digest, Sha256};

use crate::store_internal::recall_index::{
    ArchiveRecallAddress, ConversationRecallManifest, ConversationTranscriptAuxManifest,
    ConversationTranscriptPageIndex, TypedRecallIndex, ACTIVE_TASK_RUN_BY_CHAT_INDEX_NAMESPACE,
    ARCHIVE_RECALL_ADDRESS_NAMESPACE, CONTINUITY_CAPSULE_SCOPE_INDEX_NAMESPACE,
    CONVERSATION_RECALL_MANIFEST_NAMESPACE, CONVERSATION_TRANSCRIPT_AUX_MANIFEST_NAMESPACE,
    CONVERSATION_TRANSCRIPT_PAGE_NAMESPACE, TASK_LEARNING_BY_CHAT_INDEX_NAMESPACE,
};

use crate::store_internal::schema::{
    control_plane_scope_manifest_key, governed_evidence_source_claim_manifest_key,
    recall_owner_scope_binding_key, ControlPlaneScopeManifest, GovernedEvidenceOwnerClaimBinding,
    GovernedEvidenceSourceClaimManifest, RecallOwnerScopeBinding,
    AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE, AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
    AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE, CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE,
    GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE, LONG_TERM_HEAD_MANIFEST_NAMESPACE,
    LONG_TERM_VERSION_MATERIAL_NAMESPACE, LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE,
    PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE, PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
    PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE, RECALL_OWNER_SCOPE_BINDING_NAMESPACE,
    RUNTIME_SKILL_RECORD_NAMESPACE, RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
};

use crate::store_internal::transcript_query::{
    catalog_head_key, catalog_state_key, keyring_key, message_locators,
    search_message_manifest_key, term_digest, TranscriptCatalogState, TranscriptQueryKeyringV1,
    TRANSCRIPT_CATALOG_HEAD_NAMESPACE, TRANSCRIPT_CATALOG_STATE_NAMESPACE,
    TRANSCRIPT_QUERY_KEYRING_NAMESPACE,
};

use crate::store_internal::{
    GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE, GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE,
};

use crate::{
    enforce_event_key_budget, enforce_logical_key_budget, store_budget_error, MemoryStoreEvent,
    MemoryStoreEventKind, StoreBlobPrecondition, StoreCapacityBudget, StoreEventScope,
    StoreJsonPrecondition, StoreMutation, StoreMutationBatch, StoreMutationBudgetReport,
    StoreSnapshotJsonDoc,
};

#[inline(never)]
pub(crate) fn merge_json_preconditions(
    target: &mut Vec<StoreJsonPrecondition>,
    incoming: impl IntoIterator<Item = StoreJsonPrecondition>,
) -> Result<()> {
    StoreJsonPrecondition::merge(target, incoming, |namespace, key| {
        Error::config(
            "memory_write_transaction_precondition_conflict",
            format!("conflicting JSON preconditions for namespace {namespace}, key {key}"),
        )
    })
}

#[derive(Clone)]
pub struct StoreTransactionAdmission {
    pub(super) subject_authority: Option<Arc<bm_core::memory::authorization::SubjectAuthorityRoot>>,
    authority: StoreAdmissionAuthority,
    runtime_budget_authority: Option<Arc<bm_core::budget::RuntimeBudgetAuthority>>,
    report_id: String,
    operation_capacity: StoreCapacityBudget,
    #[cfg(not(target_os = "espidf"))]
    pub(super) memory_sample: Option<super::in_memory::MemoryWriteSample>,
    #[cfg(feature = "sqlite-store")]
    sqlite_sample: Option<super::sqlite_capacity_sample::SqliteWriteSample>,
}

#[derive(Clone, Debug)]
pub struct StoreAdmissionAuthority(Arc<()>);

impl StoreAdmissionAuthority {
    pub(crate) fn new() -> Self {
        Self(Arc::new(()))
    }

    fn matches(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl PartialEq for StoreAdmissionAuthority {
    fn eq(&self, other: &Self) -> bool {
        self.matches(other)
    }
}

impl Eq for StoreAdmissionAuthority {}

impl StoreTransactionAdmission {
    pub(super) fn from_validated_runtime_budget(
        report: &bm_core::budget::RuntimeBudgetReport,
        runtime_budget_authority: Arc<bm_core::budget::RuntimeBudgetAuthority>,
        authority: &StoreAdmissionAuthority,
    ) -> Self {
        let mut operation_capacity = StoreCapacityBudget::from_runtime_budget(report.store_budget);
        if matches!(
            report.store_medium,
            bm_core::budget::RuntimeStoreMedium::VolatileMemory
                | bm_core::budget::RuntimeStoreMedium::PersistentFilesystem
        ) {
            operation_capacity.kv_max_entries = operation_capacity
                .kv_max_entries
                .min(report.store_working_set.max_transaction_addresses);
            operation_capacity.event_log_max_items = operation_capacity
                .event_log_max_items
                .min(report.store_working_set.max_transaction_events);
        }
        Self {
            subject_authority: None,
            authority: authority.clone(),
            #[cfg(not(target_os = "espidf"))]
            memory_sample: (report.store_medium
                == bm_core::budget::RuntimeStoreMedium::VolatileMemory)
                .then(|| super::in_memory::MemoryWriteSample {
                    started_at: runtime_budget_authority
                        .volatile_sample_started_at(&report.report_id),
                    additional_bytes: report
                        .volatile_memory_headroom
                        .map(|headroom| headroom.additional_bytes),
                    working_set: report.store_working_set,
                    #[cfg(feature = "nonproduction-replay-harness")]
                    explicit_count_limits: report
                        .limited_by
                        .iter()
                        .any(|reason| reason == "nonproduction_store_budget_limit"),
                }),
            runtime_budget_authority: Some(runtime_budget_authority),
            report_id: report.report_id.clone(),
            operation_capacity,
            #[cfg(feature = "sqlite-store")]
            sqlite_sample: Some(
                super::sqlite_capacity_sample::SqliteWriteSample::from_report(report),
            ),
        }
    }

    #[cfg(any(test, feature = "nonproduction-replay-harness"))]
    pub(crate) fn for_nonproduction_harness(
        operation_capacity: StoreCapacityBudget,
        authority: &StoreAdmissionAuthority,
    ) -> Self {
        Self {
            subject_authority: None,
            authority: authority.clone(),
            runtime_budget_authority: None,
            #[cfg(not(target_os = "espidf"))]
            memory_sample: None,
            report_id: "nonproduction-replay-harness".to_string(),
            operation_capacity,
            #[cfg(feature = "sqlite-store")]
            sqlite_sample: None,
        }
    }

    pub fn report_id(&self) -> &str {
        &self.report_id
    }

    pub const fn operation_capacity(&self) -> StoreCapacityBudget {
        self.operation_capacity
    }

    #[cfg(feature = "sqlite-store")]
    pub(crate) fn has_sqlite_growth_sample(&self) -> bool {
        self.sqlite_sample.is_some()
    }

    #[cfg(feature = "sqlite-store")]
    pub(crate) fn sqlite_growth_budget(
        &self,
        current_main_bytes: u64,
        allocation_unit_bytes: u64,
    ) -> Result<Option<u64>> {
        self.sqlite_sample
            .map(|sample| sample.remaining(current_main_bytes, allocation_unit_bytes))
            .transpose()
    }

    pub(crate) fn validate_inside_engine_fence(
        &self,
        engine_capacity: StoreCapacityBudget,
        authority: &StoreAdmissionAuthority,
    ) -> Result<()> {
        if !self.authority.matches(authority) {
            return Err(Error::config(
                "memory_write_transaction_resource_admission",
                "transaction admission was issued by a different store authority",
            ));
        }
        if let Some(runtime_budget_authority) = &self.runtime_budget_authority {
            runtime_budget_authority
                .validate_cached_admission(&self.report_id, current_admission_unix_secs())
                .map_err(|error| error.with_stage("memory_write_transaction_resource_admission"))?;
        }
        if !engine_capacity.admits_runtime_budget(self.operation_capacity.into_runtime_budget()) {
            return Err(Error::config(
                "memory_write_transaction_resource_admission",
                "transaction admission exceeds the backend open capacity",
            ));
        }
        Ok(())
    }
}

fn current_admission_unix_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct StoreTransactionReadSet {
    pub(crate) json: BTreeSet<(String, String)>,
    pub(crate) json_prefixes: BTreeSet<(String, String)>,
    pub(crate) blobs: BTreeSet<(String, String)>,
}

impl StoreTransactionReadSet {
    fn from_request_parts(
        preconditions: &[StoreJsonPrecondition],
        mutations: &[StoreEngineMutation],
    ) -> Self {
        let mut read_set = Self::default();
        for precondition in preconditions {
            match precondition {
                StoreJsonPrecondition::Absent { namespace, key }
                | StoreJsonPrecondition::Exact { namespace, key, .. } => {
                    read_set.json.insert((namespace.clone(), key.clone()));
                }
                StoreJsonPrecondition::PrefixCount {
                    namespace, prefix, ..
                } => {
                    read_set
                        .json_prefixes
                        .insert((namespace.clone(), prefix.clone()));
                }
            }
        }
        for mutation in mutations {
            match mutation {
                StoreEngineMutation::PutJson { namespace, key, .. }
                | StoreEngineMutation::DeleteJson { namespace, key }
                | StoreEngineMutation::DeleteJsonIfPresent { namespace, key, .. } => {
                    read_set.json.insert((namespace.clone(), key.clone()));
                }
                StoreEngineMutation::PutBlob { namespace, key, .. }
                | StoreEngineMutation::DeleteBlob { namespace, key }
                | StoreEngineMutation::DeleteBlobIfPresent { namespace, key, .. } => {
                    read_set.blobs.insert((namespace.clone(), key.clone()));
                }
                StoreEngineMutation::AppendEvent { .. } => {}
            }
        }
        read_set
    }
}

#[cfg(feature = "nonproduction-replay-harness")]
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct StoreJsonAddress {
    pub namespace: String,
    pub key: String,
}

#[cfg(feature = "nonproduction-replay-harness")]
impl StoreJsonAddress {
    pub fn new(namespace: impl Into<String>, key: impl Into<String>) -> Self {
        Self {
            namespace: namespace.into(),
            key: key.into(),
        }
    }
}

#[cfg(feature = "nonproduction-replay-harness")]
pub type StoreBlobAddress = StoreJsonAddress;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConditionalDeleteEventTemplate {
    event_id: String,
    kind: MemoryStoreEventKind,
    scope: StoreEventScope,
    plane: String,
    record_key: String,
    timestamp_unix_secs: u64,
    payload: BTreeMap<String, String>,
}

impl ConditionalDeleteEventTemplate {
    pub fn new(
        event_id: impl Into<String>,
        kind: MemoryStoreEventKind,
        scope: StoreEventScope,
        timestamp_unix_secs: u64,
    ) -> Self {
        Self {
            event_id: event_id.into(),
            kind,
            scope,
            plane: String::new(),
            record_key: String::new(),
            timestamp_unix_secs,
            payload: BTreeMap::new(),
        }
    }

    pub fn with_plane(mut self, plane: impl Into<String>) -> Self {
        self.plane = plane.into();
        self
    }

    pub fn with_record_key(mut self, record_key: impl Into<String>) -> Self {
        self.record_key = record_key.into();
        self
    }

    pub fn with_payload(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.payload.insert(key.into(), value.into());
        self
    }

    pub(crate) fn event_id(&self) -> &str {
        &self.event_id
    }

    #[cfg(not(target_os = "espidf"))]
    pub(super) fn memory_input_parts(
        &self,
    ) -> (&StoreEventScope, &BTreeMap<String, String>, [&String; 3]) {
        (
            &self.scope,
            &self.payload,
            [&self.event_id, &self.plane, &self.record_key],
        )
    }

    pub(crate) fn materialize_json(&self, before_image: &Value) -> Result<MemoryStoreEvent> {
        let before_image_bytes = bm_core::compact_runtime::json::to_vec(before_image)
            .map_err(|error| Error::config("memory_write_transaction", error.to_string()))?;
        Ok(self.materialize_bytes(&before_image_bytes))
    }

    pub(crate) fn materialize_blob(&self, before_image: &[u8]) -> MemoryStoreEvent {
        self.materialize_bytes(before_image)
    }

    fn materialize_bytes(&self, before_image_bytes: &[u8]) -> MemoryStoreEvent {
        let mut event = MemoryStoreEvent::new(
            self.event_id.clone(),
            self.kind.clone(),
            self.scope.clone(),
            self.timestamp_unix_secs,
        )
        .with_plane(self.plane.clone())
        .with_record_key(self.record_key.clone())
        .with_content_hash(content_hash_from_bytes(before_image_bytes));
        event.payload = self.payload.clone();
        event
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StoreEngineMutation {
    PutJson {
        namespace: String,
        key: String,
        value: Value,
    },
    DeleteJson {
        namespace: String,
        key: String,
    },
    DeleteJsonIfPresent {
        namespace: String,
        key: String,
        event_template: Box<ConditionalDeleteEventTemplate>,
    },
    PutBlob {
        namespace: String,
        key: String,
        value: Vec<u8>,
    },
    DeleteBlob {
        namespace: String,
        key: String,
    },
    DeleteBlobIfPresent {
        namespace: String,
        key: String,
        event_template: Box<ConditionalDeleteEventTemplate>,
    },
    AppendEvent {
        event: Box<MemoryStoreEvent>,
    },
}

impl StoreEngineMutation {
    pub fn conditional_delete_event_template(
        event_id: impl Into<String>,
        kind: MemoryStoreEventKind,
        scope: StoreEventScope,
        timestamp_unix_secs: u64,
    ) -> ConditionalDeleteEventTemplate {
        ConditionalDeleteEventTemplate::new(event_id, kind, scope, timestamp_unix_secs)
    }

    pub fn delete_json_if_present(
        namespace: impl Into<String>,
        key: impl Into<String>,
        event_template: ConditionalDeleteEventTemplate,
    ) -> Self {
        Self::DeleteJsonIfPresent {
            namespace: namespace.into(),
            key: key.into(),
            event_template: Box::new(event_template),
        }
    }

    pub fn delete_blob_if_present(
        namespace: impl Into<String>,
        key: impl Into<String>,
        event_template: ConditionalDeleteEventTemplate,
    ) -> Self {
        Self::DeleteBlobIfPresent {
            namespace: namespace.into(),
            key: key.into(),
            event_template: Box::new(event_template),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct GraphRepairAuthority(());

impl GraphRepairAuthority {
    #[cfg_attr(feature = "target-esp", allow(dead_code))]
    pub(crate) fn issue_for_integrity_maintenance() -> Self {
        Self(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoreTransactionRequest {
    pub transaction_id: String,
    pub preconditions: Vec<StoreJsonPrecondition>,
    pub blob_preconditions: Vec<StoreBlobPrecondition>,
    pub mutations: Vec<StoreEngineMutation>,
    pub governed_batch: Option<Box<StoreMutationBatch>>,
    authority_write: Option<super::platform::subject_authority::AuthorityWrite>,
    graph_repair_authority: Option<GraphRepairAuthority>,
    subject_soul_authority: Option<super::subject_soul::SubjectSoulStoreMutationAuthority>,
    long_term_control_authority: Option<crate::runtime::LongTermControlAuthorization>,
    procedural_authority_initialization: bool,
    procedural_mutation_authority:
        Option<super::procedural_feedback::ProceduralMutationAuthorization>,
    procedural_intake_authority: Option<crate::learning::ProceduralIntakeAuthorization>,
    governed_long_term_retention_limit: Option<usize>,
    governed_runtime_skill_owner_limit: Option<usize>,
    agent_tool_experience_budget:
        Option<crate::store_internal::agent_tool_experience::AgentToolExperienceStoreBudget>,
    read_set: StoreTransactionReadSet,
}

impl StoreTransactionRequest {
    pub fn new(
        transaction_id: impl Into<String>,
        preconditions: Vec<StoreJsonPrecondition>,
        mutations: Vec<StoreEngineMutation>,
        governed_batch: Option<Box<StoreMutationBatch>>,
    ) -> Self {
        let read_set = StoreTransactionReadSet::from_request_parts(&preconditions, &mutations);
        Self {
            transaction_id: transaction_id.into(),
            preconditions,
            blob_preconditions: Vec::new(),
            mutations,
            governed_batch,
            authority_write: None,
            graph_repair_authority: None,
            subject_soul_authority: None,
            long_term_control_authority: None,
            procedural_authority_initialization: false,
            procedural_mutation_authority: None,
            procedural_intake_authority: None,
            governed_long_term_retention_limit: None,
            governed_runtime_skill_owner_limit: None,
            agent_tool_experience_budget: None,
            read_set,
        }
    }

    pub(super) fn with_authority_write(
        mut self,
        permit: super::platform::subject_authority::AuthorityWrite,
    ) -> Self {
        self.authority_write = Some(permit);
        self
    }

    pub(super) fn initializes_authority_directory(&self) -> bool {
        self.authority_write
            .as_ref()
            .is_some_and(|write| write.first_space)
    }

    pub(crate) fn authorize_long_term_control(
        mut self,
        authority: crate::runtime::LongTermControlAuthorization,
    ) -> Self {
        self.long_term_control_authority = Some(authority);
        self
    }

    pub(crate) fn authorize_subject_soul(
        mut self,
        authority: super::subject_soul::SubjectSoulStoreMutationAuthority,
    ) -> Self {
        self.subject_soul_authority = Some(authority);
        self
    }

    pub(crate) fn with_procedural_authority_initialization(mut self) -> Self {
        self.procedural_authority_initialization = true;
        self
    }

    pub(crate) fn authorize_procedural_mutation(
        mut self,
        authority: super::procedural_feedback::ProceduralMutationAuthorization,
    ) -> Self {
        self.procedural_mutation_authority = Some(authority);
        self
    }

    pub(crate) fn authorize_procedural_intake(
        mut self,
        authority: crate::learning::ProceduralIntakeAuthorization,
    ) -> Self {
        self.procedural_intake_authority = Some(authority);
        self
    }

    pub(crate) fn with_blob_preconditions(
        mut self,
        preconditions: Vec<StoreBlobPrecondition>,
    ) -> Self {
        for precondition in &preconditions {
            let (namespace, key) = match precondition {
                StoreBlobPrecondition::Absent { namespace, key }
                | StoreBlobPrecondition::ExactDigest { namespace, key, .. } => (namespace, key),
            };
            self.read_set.blobs.insert((namespace.clone(), key.clone()));
        }
        self.blob_preconditions.extend(preconditions);
        self
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    pub fn with_blob_absent_precondition(
        self,
        namespace: impl Into<String>,
        key: impl Into<String>,
    ) -> Self {
        self.with_blob_preconditions(vec![StoreBlobPrecondition::Absent {
            namespace: namespace.into(),
            key: key.into(),
        }])
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    pub fn with_blob_exact_digest_precondition(
        self,
        namespace: impl Into<String>,
        key: impl Into<String>,
        content_digest: impl Into<String>,
    ) -> Self {
        self.with_blob_preconditions(vec![StoreBlobPrecondition::ExactDigest {
            namespace: namespace.into(),
            key: key.into(),
            content_digest: content_digest.into(),
        }])
    }

    pub(crate) fn authorize_graph_repair(mut self, authority: GraphRepairAuthority) -> Self {
        self.graph_repair_authority = Some(authority);
        self
    }

    pub(crate) fn include_governed_json_reads(
        mut self,
        addresses: impl IntoIterator<Item = (String, String)>,
    ) -> Self {
        self.read_set.json.extend(addresses);
        self
    }

    pub(crate) fn include_governed_json_prefix_reads(
        mut self,
        prefixes: impl IntoIterator<Item = (String, String)>,
    ) -> Self {
        self.read_set.json_prefixes.extend(prefixes);
        self
    }

    fn graph_repair_authorized(&self) -> bool {
        self.graph_repair_authority.is_some()
    }

    pub(crate) fn with_governed_long_term_retention_limit(mut self, limit: usize) -> Self {
        self.governed_long_term_retention_limit = Some(limit);
        self
    }

    fn governed_long_term_retention_limit(&self) -> Option<usize> {
        self.governed_long_term_retention_limit
    }

    pub(crate) fn with_governed_runtime_skill_owner_limit(mut self, limit: usize) -> Self {
        self.governed_runtime_skill_owner_limit = Some(limit);
        self
    }

    fn governed_runtime_skill_owner_limit(&self) -> Option<usize> {
        self.governed_runtime_skill_owner_limit
    }

    pub(crate) fn with_agent_tool_experience_budget(
        mut self,
        budget: crate::store_internal::agent_tool_experience::AgentToolExperienceStoreBudget,
    ) -> Self {
        self.agent_tool_experience_budget = Some(budget);
        self
    }

    fn agent_tool_experience_budget(
        &self,
    ) -> Option<crate::store_internal::agent_tool_experience::AgentToolExperienceStoreBudget> {
        self.agent_tool_experience_budget
    }

    pub(crate) fn read_set(&self) -> &StoreTransactionReadSet {
        &self.read_set
    }

    pub(crate) fn verify_read_set_freshness(&self) -> Result<()> {
        let stale = || {
            Error::config_code(
                "memory_write_transaction_preflight_failed",
                "transaction_read_set_stale",
            )
        };
        for precondition in &self.preconditions {
            match precondition {
                StoreJsonPrecondition::Absent { namespace, key }
                | StoreJsonPrecondition::Exact { namespace, key, .. } => {
                    if !self
                        .read_set
                        .json
                        .contains(&(namespace.clone(), key.clone()))
                    {
                        return Err(stale());
                    }
                }
                StoreJsonPrecondition::PrefixCount {
                    namespace, prefix, ..
                } => {
                    if !self
                        .read_set
                        .json_prefixes
                        .contains(&(namespace.clone(), prefix.clone()))
                    {
                        return Err(stale());
                    }
                }
            }
        }
        for precondition in &self.blob_preconditions {
            let (namespace, key) = match precondition {
                StoreBlobPrecondition::Absent { namespace, key }
                | StoreBlobPrecondition::ExactDigest { namespace, key, .. } => (namespace, key),
            };
            if !self
                .read_set
                .blobs
                .contains(&(namespace.clone(), key.clone()))
            {
                return Err(stale());
            }
        }
        for mutation in &self.mutations {
            match mutation {
                StoreEngineMutation::PutJson { namespace, key, .. }
                | StoreEngineMutation::DeleteJson { namespace, key }
                | StoreEngineMutation::DeleteJsonIfPresent { namespace, key, .. } => {
                    if !self
                        .read_set
                        .json
                        .contains(&(namespace.clone(), key.clone()))
                    {
                        return Err(stale());
                    }
                }
                StoreEngineMutation::PutBlob { namespace, key, .. }
                | StoreEngineMutation::DeleteBlob { namespace, key }
                | StoreEngineMutation::DeleteBlobIfPresent { namespace, key, .. } => {
                    if !self
                        .read_set
                        .blobs
                        .contains(&(namespace.clone(), key.clone()))
                    {
                        return Err(stale());
                    }
                }
                StoreEngineMutation::AppendEvent { .. } => {}
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoreTransactionReport {
    pub transaction_id: String,
    pub changed_json: usize,
    pub changed_blobs: usize,
    /// The committed write introduced a semantic job or fenced a changed procedural source.
    pub(crate) learning_work_enqueued: bool,
    pub appended_events: usize,
    pub event_ids: Vec<String>,
    pub budget_report: StoreMutationBudgetReport,
}

#[cfg(feature = "nonproduction-replay-harness")]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StoreConsistentReadRequest {
    pub json: Vec<StoreJsonAddress>,
    pub blobs: Vec<StoreBlobAddress>,
    pub include_events: bool,
}

#[cfg(feature = "nonproduction-replay-harness")]
impl StoreConsistentReadRequest {
    pub fn json(keys: impl IntoIterator<Item = StoreJsonAddress>) -> Self {
        Self {
            json: keys.into_iter().collect(),
            blobs: Vec::new(),
            include_events: false,
        }
    }
}

#[cfg(feature = "nonproduction-replay-harness")]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StoreConsistentReadResult {
    pub json: Vec<StoreConsistentJsonRead>,
    pub blobs: Vec<StoreConsistentBlobRead>,
    pub events: Vec<MemoryStoreEvent>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct StoreBoundedKnownJsonRead {
    pub namespace: String,
    pub key: String,
    pub value: Option<Value>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoreBoundedKnownBlobRead {
    pub namespace: String,
    pub key: String,
    pub value: Option<Vec<u8>>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct StoreBoundedKnownKeyReadResult {
    pub json: Vec<StoreBoundedKnownJsonRead>,
    pub blobs: Vec<StoreBoundedKnownBlobRead>,
    pub events: Vec<MemoryStoreEvent>,
    pub receipt: StoreReadReceipt,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StoreReadReceipt {
    pub state_digest: String,
    pub json_doc_count: usize,
    pub blob_count: usize,
    pub event_count: usize,
    pub entry_count: usize,
    pub json_bytes: usize,
    pub blob_bytes: usize,
}

pub(crate) fn json_prefix_keys<T>(
    json: &std::collections::BTreeMap<(String, String), T>,
    namespace: &str,
    prefix: &str,
    after: &str,
    limit: usize,
) -> Vec<String> {
    use std::ops::Bound::{Excluded, Included, Unbounded};
    let start = if after >= prefix {
        Excluded((namespace.to_owned(), after.to_owned()))
    } else {
        Included((namespace.to_owned(), prefix.to_owned()))
    };
    json.range((start, Unbounded))
        .map(|((n, k), _)| (n, k))
        .take_while(|(n, k)| *n == namespace && k.starts_with(prefix))
        .take(limit)
        .map(|(_, k)| k.clone())
        .collect()
}

pub trait StoreImmutableReadSession {
    /// Return matching keys in ascending order, strictly after the cursor, on this generation.
    fn json_keys_with_prefix(
        &mut self,
        _namespace: &str,
        _prefix: &str,
        _after: &str,
        _limit: usize,
    ) -> Result<Vec<String>> {
        Err(Error::config(
            "store_catalog_read_session",
            "pinned JSON key range unavailable",
        ))
    }
    fn recent_catalog_heads(
        &mut self,
        _space: &str,
        _subject: &str,
        _channel: &str,
        _limit: usize,
    ) -> Result<Vec<bm_core::memory::ConversationCatalogHead>> {
        Err(Error::config(
            "store_catalog_read_session",
            "pinned transcript directory is unavailable",
        ))
    }
    fn read_json_known_keys(
        &mut self,
        addresses: &[(String, String)],
    ) -> Result<Vec<StoreBoundedKnownJsonRead>>;
    fn read_blob_known_keys(
        &mut self,
        addresses: &[(String, String)],
    ) -> Result<Vec<StoreBoundedKnownBlobRead>>;
    fn receipt(&self) -> Result<StoreReadReceipt>;

    fn begin_catalog_scan(&mut self) -> Result<()> {
        Err(Error::config(
            "store_catalog_read_session",
            "backend does not support a pinned catalog scan",
        ))
    }

    fn checkpoint_catalog_batch(&mut self) -> Result<StoreReadReceipt> {
        Err(Error::config(
            "store_catalog_read_session",
            "backend does not support catalog batch checkpoints",
        ))
    }
}

pub(crate) struct StoreReadSessionState {
    capacity: StoreCapacityBudget,
    poisoned: bool,
    json_reads: Vec<StoreBoundedKnownJsonRead>,
    blob_reads: Vec<StoreBoundedKnownBlobRead>,
    seen_json: BTreeSet<(String, String)>,
    seen_blobs: BTreeSet<(String, String)>,
    json_bytes: usize,
    blob_bytes: usize,
    catalog_digest: Option<Sha256>,
    catalog_receipt: StoreReadReceipt,
    catalog_checkpoints: usize,
}

impl StoreReadSessionState {
    pub(crate) fn new(capacity: StoreCapacityBudget) -> Self {
        Self {
            capacity,
            poisoned: false,
            json_reads: Vec::new(),
            blob_reads: Vec::new(),
            seen_json: BTreeSet::new(),
            seen_blobs: BTreeSet::new(),
            json_bytes: 0,
            blob_bytes: 0,
            catalog_digest: None,
            catalog_receipt: StoreReadReceipt::default(),
            catalog_checkpoints: 0,
        }
    }

    pub(crate) fn begin_catalog_scan(&mut self) -> Result<()> {
        if self.poisoned
            || self.catalog_digest.is_some()
            || !self.json_reads.is_empty()
            || !self.blob_reads.is_empty()
        {
            return Err(Error::config(
                "store_catalog_read_session",
                "catalog mode must begin before the first read",
            ));
        }
        let mut hasher = Sha256::new();
        hasher.update(b"beetle_memory_immutable_catalog_read_session_v1");
        self.catalog_digest = Some(hasher);
        Ok(())
    }

    pub(crate) fn checkpoint_catalog_batch(&mut self) -> Result<StoreReadReceipt> {
        if self.poisoned || self.catalog_digest.is_none() {
            return Err(Error::config(
                "store_catalog_read_session",
                "catalog checkpoint requires an active healthy catalog session",
            ));
        }
        let batch = match immutable_read_session_receipt(
            &self.json_reads,
            &self.blob_reads,
            self.json_bytes,
            self.blob_bytes,
        ) {
            Ok(batch) => batch,
            Err(error) => return self.fail(error),
        };
        if batch.entry_count == 0 {
            return Ok(batch);
        }
        if self.catalog_checkpoints >= self.capacity.kv_max_entries {
            return self.fail(Error::config(
                "store_consistent_read_budget_exceeded",
                "catalog batch count exceeds the Store entry ceiling",
            ));
        }
        let next = (|| -> Result<(StoreReadReceipt, usize)> {
            let add = |left: usize, right: usize, field: &'static str| {
                left.checked_add(right)
                    .ok_or_else(|| Error::config("store_catalog_read_session", field))
            };
            Ok((
                StoreReadReceipt {
                    state_digest: String::new(),
                    json_doc_count: add(
                        self.catalog_receipt.json_doc_count,
                        batch.json_doc_count,
                        "JSON count overflow",
                    )?,
                    blob_count: add(
                        self.catalog_receipt.blob_count,
                        batch.blob_count,
                        "blob count overflow",
                    )?,
                    event_count: 0,
                    entry_count: add(
                        self.catalog_receipt.entry_count,
                        batch.entry_count,
                        "entry count overflow",
                    )?,
                    json_bytes: add(
                        self.catalog_receipt.json_bytes,
                        batch.json_bytes,
                        "JSON byte count overflow",
                    )?,
                    blob_bytes: add(
                        self.catalog_receipt.blob_bytes,
                        batch.blob_bytes,
                        "blob byte count overflow",
                    )?,
                },
                add(
                    self.catalog_checkpoints,
                    1,
                    "catalog checkpoint count overflow",
                )?,
            ))
        })();
        let (next_receipt, next_checkpoints) = match next {
            Ok(next) => next,
            Err(error) => return self.fail(error),
        };
        let digest = self.catalog_digest.as_mut().expect("catalog mode checked");
        update_read_digest(digest, batch.state_digest.as_bytes());
        self.catalog_receipt = next_receipt;
        self.catalog_checkpoints = next_checkpoints;
        self.json_reads.clear();
        self.blob_reads.clear();
        self.seen_json.clear();
        self.seen_blobs.clear();
        self.json_bytes = 0;
        self.blob_bytes = 0;
        Ok(batch)
    }

    pub(crate) fn record_json(
        &mut self,
        namespace: &str,
        key: &str,
        value: Option<Value>,
    ) -> Result<StoreBoundedKnownJsonRead> {
        if self.poisoned {
            return Err(immutable_read_session_poisoned_error());
        }
        let result = (|| {
            enforce_logical_key_budget(
                self.capacity,
                namespace,
                key,
                "store_immutable_read_session",
            )?;
            let address = (namespace.to_string(), key.to_string());
            if self.seen_json.contains(&address) {
                return Err(Error::config(
                    "store_immutable_read_session",
                    format!("duplicate JSON address {namespace}/{key} across one read session"),
                ));
            }
            self.enforce_entry_ceiling_with_one_more()?;
            let next_json_bytes = value
                .as_ref()
                .map(serialized_json_len)
                .transpose()?
                .map_or(Ok(self.json_bytes), |value_bytes| {
                    self.json_bytes.checked_add(value_bytes).ok_or_else(|| {
                        Error::config("store_immutable_read_session", "JSON byte count overflow")
                    })
                })?;
            if next_json_bytes > self.capacity.snapshot_max_bytes {
                return Err(Error::config(
                    "store_consistent_read_budget_exceeded",
                    format!(
                        "JSON bytes {next_json_bytes} exceed {}",
                        self.capacity.snapshot_max_bytes
                    ),
                ));
            }
            let read = StoreBoundedKnownJsonRead {
                namespace: namespace.to_string(),
                key: key.to_string(),
                value,
            };
            self.seen_json.insert(address);
            self.json_bytes = next_json_bytes;
            self.json_reads.push(read.clone());
            Ok(read)
        })();
        self.finish(result)
    }

    pub(crate) fn record_blob(
        &mut self,
        namespace: &str,
        key: &str,
        value: Option<Vec<u8>>,
    ) -> Result<StoreBoundedKnownBlobRead> {
        if self.poisoned {
            return Err(immutable_read_session_poisoned_error());
        }
        let result = (|| {
            enforce_logical_key_budget(
                self.capacity,
                namespace,
                key,
                "store_immutable_read_session",
            )?;
            let address = (namespace.to_string(), key.to_string());
            if self.seen_blobs.contains(&address) {
                return Err(Error::config(
                    "store_immutable_read_session",
                    format!("duplicate blob address {namespace}/{key} across one read session"),
                ));
            }
            self.enforce_entry_ceiling_with_one_more()?;
            let next_blob_bytes = value.as_ref().map_or(Ok(self.blob_bytes), |value| {
                self.blob_bytes.checked_add(value.len()).ok_or_else(|| {
                    Error::config("store_immutable_read_session", "blob byte count overflow")
                })
            })?;
            if next_blob_bytes > self.capacity.blob_max_bytes {
                return Err(Error::config(
                    "store_consistent_read_budget_exceeded",
                    format!(
                        "blob bytes {next_blob_bytes} exceed {}",
                        self.capacity.blob_max_bytes
                    ),
                ));
            }
            let read = StoreBoundedKnownBlobRead {
                namespace: namespace.to_string(),
                key: key.to_string(),
                value,
            };
            self.seen_blobs.insert(address);
            self.blob_bytes = next_blob_bytes;
            self.blob_reads.push(read.clone());
            Ok(read)
        })();
        self.finish(result)
    }

    pub(crate) fn receipt(&self) -> Result<StoreReadReceipt> {
        if self.poisoned {
            return Err(immutable_read_session_poisoned_error());
        }
        if let Some(digest) = &self.catalog_digest {
            let current = immutable_read_session_receipt(
                &self.json_reads,
                &self.blob_reads,
                self.json_bytes,
                self.blob_bytes,
            )?;
            let mut digest = digest.clone();
            if current.entry_count != 0 {
                update_read_digest(&mut digest, current.state_digest.as_bytes());
            }
            return Ok(StoreReadReceipt {
                state_digest: format!("{:x}", digest.finalize()),
                json_doc_count: self
                    .catalog_receipt
                    .json_doc_count
                    .checked_add(current.json_doc_count)
                    .ok_or_else(|| {
                        Error::config("store_catalog_read_session", "JSON count overflow")
                    })?,
                blob_count: self
                    .catalog_receipt
                    .blob_count
                    .checked_add(current.blob_count)
                    .ok_or_else(|| {
                        Error::config("store_catalog_read_session", "blob count overflow")
                    })?,
                event_count: 0,
                entry_count: self
                    .catalog_receipt
                    .entry_count
                    .checked_add(current.entry_count)
                    .ok_or_else(|| {
                        Error::config("store_catalog_read_session", "entry count overflow")
                    })?,
                json_bytes: self
                    .catalog_receipt
                    .json_bytes
                    .checked_add(current.json_bytes)
                    .ok_or_else(|| {
                        Error::config("store_catalog_read_session", "JSON byte count overflow")
                    })?,
                blob_bytes: self
                    .catalog_receipt
                    .blob_bytes
                    .checked_add(current.blob_bytes)
                    .ok_or_else(|| {
                        Error::config("store_catalog_read_session", "blob byte count overflow")
                    })?,
            });
        }
        immutable_read_session_receipt(
            &self.json_reads,
            &self.blob_reads,
            self.json_bytes,
            self.blob_bytes,
        )
    }

    #[cfg(feature = "sqlite-store")]
    pub(crate) fn remaining_json_bytes(&self) -> usize {
        self.capacity
            .snapshot_max_bytes
            .saturating_sub(self.json_bytes)
    }

    #[cfg(feature = "sqlite-store")]
    pub(crate) fn remaining_blob_bytes(&self) -> usize {
        self.capacity.blob_max_bytes.saturating_sub(self.blob_bytes)
    }

    pub(crate) fn fail<T>(&mut self, error: Error) -> Result<T> {
        self.poisoned = true;
        Err(error)
    }

    fn finish<T>(&mut self, result: Result<T>) -> Result<T> {
        match result {
            Ok(value) => Ok(value),
            Err(error) => self.fail(error),
        }
    }

    fn enforce_entry_ceiling_with_one_more(&self) -> Result<()> {
        let entries = self
            .seen_json
            .len()
            .checked_add(self.seen_blobs.len())
            .and_then(|count| count.checked_add(1))
            .ok_or_else(|| {
                Error::config(
                    "store_consistent_read_budget_exceeded",
                    "immutable read entry count overflow",
                )
            })?;
        if entries > self.capacity.kv_max_entries {
            return Err(Error::config(
                "store_consistent_read_budget_exceeded",
                format!(
                    "requested entries {entries} exceed {}",
                    self.capacity.kv_max_entries
                ),
            ));
        }
        Ok(())
    }
}

fn immutable_read_session_poisoned_error() -> Error {
    Error::config(
        "store_immutable_read_session_poisoned",
        "immutable read session failed earlier and cannot resume or emit a receipt",
    )
}

pub(crate) fn validate_immutable_read_session_capacity(
    engine_capacity: StoreCapacityBudget,
    requested_capacity: StoreCapacityBudget,
) -> Result<()> {
    if engine_capacity.admits_runtime_budget(requested_capacity.into_runtime_budget()) {
        Ok(())
    } else {
        Err(Error::config(
            "store_immutable_read_session_admission",
            "requested immutable read capacity exceeds the engine capacity",
        ))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoreGovernedEvidenceExactReadRequest {
    pub memory_space_id: String,
    pub mounted_subject_id: String,
    pub owner_keys: Vec<String>,
    pub include_all_manifest_bindings: bool,
    pub allow_missing_manifest_for_empty_scope: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct StoreGovernedEvidenceOwnerClaimRead {
    pub owner_key: String,
    pub owner: Option<Value>,
    pub claim_key: Option<String>,
    pub claim: Option<Value>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StoreGovernedEvidenceScopeIndexReceipt {
    pub owner_count: usize,
    pub claim_count: usize,
    pub owner_keys_digest: String,
    pub claim_keys_digest: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct StoreGovernedEvidenceExactReadResult {
    pub manifest: Option<GovernedEvidenceSourceClaimManifest>,
    pub reads: Vec<StoreGovernedEvidenceOwnerClaimRead>,
    pub scope_index: StoreGovernedEvidenceScopeIndexReceipt,
    pub entry_count: usize,
    pub json_bytes: usize,
    pub blob_bytes: usize,
    pub receipt: StoreReadReceipt,
}

#[cfg(feature = "nonproduction-replay-harness")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoreConsistentJsonRead {
    pub address: StoreJsonAddress,
    pub value: Option<Value>,
}

#[cfg(feature = "nonproduction-replay-harness")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoreConsistentBlobRead {
    pub address: StoreBlobAddress,
    pub value: Option<Vec<u8>>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct BackendTransactionState {
    pub(crate) json: BTreeMap<(String, String), Value>,
    pub(crate) blobs: BTreeMap<(String, String), Vec<u8>>,
    pub(crate) events: Vec<MemoryStoreEvent>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct StoreBackendUsage {
    pub(crate) kv_entries: usize,
    pub(crate) blob_bytes: usize,
    pub(crate) event_count: usize,
}

impl StoreBackendUsage {
    /// The planner bounds the touched post-image for media which govern total
    /// growth from measured bytes. Existing history consumes no work in this operation.
    pub(crate) fn touched(state: &BackendTransactionState) -> Self {
        Self {
            kv_entries: state.json.len().saturating_add(state.blobs.len()),
            blob_bytes: state.blobs.values().map(Vec::len).sum(),
            event_count: 0,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct StoreTransactionContext {
    pub(crate) touched: BackendTransactionState,
    pub(crate) usage: StoreBackendUsage,
    pub(crate) existing_event_ids: BTreeSet<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct StoreTransactionPlan {
    pub(crate) effective_mutations: Vec<StoreEngineMutation>,
    pub(crate) report: StoreTransactionReport,
}

/// Complete the known-key Soul/source read graph under the backend's lock.
/// Both old and proposed values are roots: deleting/replacing a source must
/// still discover its previous dependents. Missing reads are visited once and
/// remain missing for post-image validation; no fallback or namespace scan.
pub(crate) fn expand_owner_transaction_dependencies(
    request: &StoreTransactionRequest,
    capacity: StoreCapacityBudget,
    touched: &mut BackendTransactionState,
    mut page: impl FnMut(&str, &str, &str, usize) -> Result<Vec<String>>,
    mut read_json: impl FnMut(&str, &str, usize) -> Result<Option<Value>>,
) -> Result<()> {
    use super::platform::withdrawal::Withdrawal;
    use bm_core::memory::GovernedOwnerRevisionRef;
    fn enqueue(
        withdrawal: &mut Withdrawal<'_>,
        terminal_lt_refs: &mut BTreeSet<(String, String, GovernedOwnerRevisionRef)>,
        seen_lt_scope_keys_by_pred: &mut BTreeMap<
            (String, String, GovernedOwnerRevisionRef),
            Vec<String>,
        >,
        namespace: &str,
        value: &Value,
        capacity: StoreCapacityBudget,
        visited: &BTreeSet<(String, String)>,
        pending: &mut BTreeSet<(String, String)>,
    ) -> Result<()> {
        if serialized_json_len(value)? > capacity.snapshot_max_bytes {
            return Err(store_budget_error(
                "Soul dependency document exceeds byte budget",
            ));
        }
        let mut emit = |address: (String, String)| {
            if !visited.contains(&address) && !pending.contains(&address) {
                if visited.len().saturating_add(pending.len()) >= capacity.kv_max_entries {
                    return Err(store_budget_error(
                        "Soul dependency read-set exceeds address budget",
                    ));
                }
                enforce_logical_key_budget(
                    capacity,
                    &address.0,
                    &address.1,
                    "memory_write_transaction",
                )?;
                pending.insert(address);
            }
            Ok(())
        };
        let (lt_addresses, decoded_lt_head, decoded_lt_scope) =
            super::platform::long_term_source_dependency_addresses_with_decoded(
                namespace, value, withdrawal,
            )?;
        for address in lt_addresses {
            emit(address)?;
        }
        for address in
            super::perception::perception_transaction_dependency_addresses(namespace, value)?
        {
            emit(address)?;
        }
        super::subject_soul::subject_soul_transaction_dependencies(namespace, value, &mut emit)?;
        let node = super::procedural_feedback::procedural_dependency_node(namespace, value, false)?;
        for address in node.addresses {
            emit(address)?;
        }
        if let Some(head) = decoded_lt_head {
            let predecessors = if withdrawal.current_only() {
                head.terminal_transition_ref.clone().into_iter().collect()
            } else {
                super::platform::long_term_head_transition_predecessors(&head)?
            };
            for predecessor_ref in predecessors {
                let key = (
                    head.memory_space_id.clone(),
                    head.factual_owner_id.clone(),
                    predecessor_ref,
                );
                if terminal_lt_refs.insert(key.clone()) {
                    if let Some(control_keys) = seen_lt_scope_keys_by_pred.get(&key) {
                        for control_key in control_keys {
                            emit((
                                LONG_TERM_CONTROL_REVISION_NAMESPACE.into(),
                                control_key.clone(),
                            ))?;
                        }
                    }
                }
            }
        } else if let Some(scope) = decoded_lt_scope {
            let mut first_per_pred = BTreeSet::new();
            for binding in &scope.transition_bindings {
                if !first_per_pred.insert(&binding.predecessor) {
                    continue;
                }
                let key = (
                    scope.memory_space_id.clone(),
                    scope.factual_owner_id.clone(),
                    binding.predecessor.clone(),
                );
                if terminal_lt_refs.contains(&key) {
                    emit((
                        LONG_TERM_CONTROL_REVISION_NAMESPACE.into(),
                        binding.control_revision_physical_key.clone(),
                    ))?;
                }
                seen_lt_scope_keys_by_pred
                    .entry(key)
                    .or_default()
                    .push(binding.control_revision_physical_key.clone());
            }
        }
        Ok(())
    }
    let mut withdrawal = Withdrawal::new(request);
    let mut terminal_lt_refs = BTreeSet::new();
    let mut seen_lt_scope_keys_by_pred = BTreeMap::new();
    let mut visited = request.read_set().json.clone();
    visited.extend(touched.json.keys().cloned());
    let mut bytes = touched.json.values().try_fold(0usize, |total, value| {
        total
            .checked_add(serialized_json_len(value)?)
            .ok_or_else(|| store_budget_error("Soul dependency read bytes overflow"))
    })?;
    if visited.len() > capacity.kv_max_entries || bytes > capacity.snapshot_max_bytes {
        return Err(store_budget_error(
            "initial transaction read-set exceeds operation budget",
        ));
    }
    let mut pending = BTreeSet::new();
    for ((namespace, _), value) in &touched.json {
        enqueue(
            &mut withdrawal,
            &mut terminal_lt_refs,
            &mut seen_lt_scope_keys_by_pred,
            namespace,
            value,
            capacity,
            &visited,
            &mut pending,
        )?;
    }
    for mutation in &request.mutations {
        if let StoreEngineMutation::PutJson {
            namespace, value, ..
        } = mutation
        {
            enqueue(
                &mut withdrawal,
                &mut terminal_lt_refs,
                &mut seen_lt_scope_keys_by_pred,
                namespace,
                value,
                capacity,
                &visited,
                &mut pending,
            )?;
        }
    }
    // First resolve factual material under the same fence, then its graph consumers.
    for graph_phase in [false, true] {
        if graph_phase {
            withdrawal.enqueue_graph_scopes(
                capacity,
                &visited,
                &mut pending,
                &mut page,
                &mut read_json,
            )?;
        }
        while let Some(address) = pending.pop_first() {
            if !visited.insert(address.clone()) {
                continue;
            }
            if visited.len() > capacity.kv_max_entries || bytes > capacity.snapshot_max_bytes {
                return Err(store_budget_error(
                    "Soul dependency read-set exceeds operation budget",
                ));
            }
            let (namespace, key) = &address;
            enforce_logical_key_budget(capacity, namespace, key, "memory_write_transaction")?;
            if let Some(value) = read_json(namespace, key, capacity.snapshot_max_bytes - bytes)? {
                bytes = bytes
                    .checked_add(serialized_json_len(&value)?)
                    .ok_or_else(|| store_budget_error("Soul dependency read bytes overflow"))?;
                if bytes > capacity.snapshot_max_bytes {
                    return Err(store_budget_error(
                        "Soul dependency read-set exceeds byte budget",
                    ));
                }
                enqueue(
                    &mut withdrawal,
                    &mut terminal_lt_refs,
                    &mut seen_lt_scope_keys_by_pred,
                    namespace,
                    &value,
                    capacity,
                    &visited,
                    &mut pending,
                )?;
                touched.json.insert(address, value);
            }
        }
    }
    Ok(())
}

pub(crate) fn apply_transaction(
    admission: &StoreTransactionAdmission,
    request: &StoreTransactionRequest,
    context: &StoreTransactionContext,
) -> Result<StoreTransactionPlan> {
    if request.transaction_id.trim().is_empty() {
        return Err(Error::config(
            "memory_write_transaction_preflight_failed",
            "transaction_id is required",
        ));
    }
    request.verify_read_set_freshness()?;
    let capacity = admission.operation_capacity();
    let current = &context.touched;
    let current_json_bytes = current.json.values().try_fold(0_usize, |total, value| {
        total
            .checked_add(serialized_json_len(value)?)
            .ok_or_else(|| store_budget_error("transaction JSON read-set byte count overflow"))
    })?;
    if current.json.len() > capacity.kv_max_entries
        || current_json_bytes > capacity.snapshot_max_bytes
    {
        return Err(store_budget_error(
            "transaction JSON read-set exceeds the pinned operation budget",
        ));
    }
    let effective_mutations = materialize_conditional_mutations(request, current)?;
    validate_preconditions(capacity, &request.preconditions, &current.json)?;
    validate_blob_preconditions(capacity, &request.blob_preconditions, &current.blobs)?;

    if request.initializes_authority_directory() && context.usage.kv_entries != 0 {
        return Err(Error::config_code(
            "subject_authority_store",
            "nonempty_store_without_authority",
        ));
    }
    let mut next = current.clone();
    let mut changed_json = BTreeSet::new();
    let mut new_semantic_job = false;
    let mut changed_blobs = BTreeSet::new();
    let mut event_ids = Vec::new();
    let mut known_event_ids = context.existing_event_ids.clone();
    let mut mutated_json = BTreeSet::new();
    let mut mutated_blobs = BTreeSet::new();

    for mutation in &effective_mutations {
        if let StoreEngineMutation::PutJson { namespace, .. }
        | StoreEngineMutation::DeleteJson { namespace, .. } = mutation
        {
            if namespace == super::platform::subject_authority::NAMESPACE
                && request.authority_write.is_none()
            {
                return Err(Error::config_code(
                    "subject_authority_store",
                    "reserved_namespace",
                ));
            }
        }
        match mutation {
            StoreEngineMutation::PutJson {
                namespace,
                key,
                value,
            } => {
                enforce_logical_key_budget(capacity, namespace, key, "memory_write_transaction")?;
                reject_duplicate_mutation(&mut mutated_json, namespace, key)?;
                let previous = next
                    .json
                    .insert((namespace.clone(), key.clone()), value.clone());
                new_semantic_job |= previous.is_none()
                    && namespace == bm_core::memory::POST_TURN_GOVERNANCE_JOB_NAMESPACE;
                changed_json.insert((namespace.clone(), key.clone()));
            }
            StoreEngineMutation::DeleteJson { namespace, key } => {
                enforce_logical_key_budget(capacity, namespace, key, "memory_write_transaction")?;
                reject_duplicate_mutation(&mut mutated_json, namespace, key)?;
                if next
                    .json
                    .remove(&(namespace.clone(), key.clone()))
                    .is_some()
                {
                    changed_json.insert((namespace.clone(), key.clone()));
                }
            }
            StoreEngineMutation::DeleteJsonIfPresent { .. }
            | StoreEngineMutation::DeleteBlobIfPresent { .. } => {
                return Err(Error::config(
                    "memory_write_transaction_preflight_failed",
                    "conditional mutation reached the primitive transaction executor",
                ));
            }
            StoreEngineMutation::PutBlob {
                namespace,
                key,
                value,
            } => {
                enforce_logical_key_budget(capacity, namespace, key, "memory_write_transaction")?;
                reject_duplicate_mutation(&mut mutated_blobs, namespace, key)?;
                next.blobs
                    .insert((namespace.clone(), key.clone()), value.clone());
                changed_blobs.insert((namespace.clone(), key.clone()));
            }
            StoreEngineMutation::DeleteBlob { namespace, key } => {
                enforce_logical_key_budget(capacity, namespace, key, "memory_write_transaction")?;
                reject_duplicate_mutation(&mut mutated_blobs, namespace, key)?;
                if next
                    .blobs
                    .remove(&(namespace.clone(), key.clone()))
                    .is_some()
                {
                    changed_blobs.insert((namespace.clone(), key.clone()));
                }
            }
            StoreEngineMutation::AppendEvent { event } => {
                enforce_event_key_budget(capacity, event, "memory_write_transaction")?;
                if !known_event_ids.insert(event.event_id.clone()) {
                    return Err(Error::config(
                        "store_event_log",
                        format!("duplicate event id {}", event.event_id),
                    ));
                }
                event_ids.push(event.event_id.clone());
                next.events.push((**event).clone());
            }
        }
    }

    // Lifecycle continuity is an engine invariant, including primitive callers
    // without optional governed-batch reporting metadata.
    super::platform::validate_runtime_skill_owner_transitions(current, &next, &changed_json)?;
    super::subject_soul::validate_subject_soul_source_transition(current, &next)?;
    let mut source_fences = super::procedural_feedback::source_dependents::validate_transition(
        current,
        &next,
        &request.transaction_id,
        &request.preconditions,
    )?;
    source_fences.extend(
        super::procedural_feedback::transcript_control::validate_transition(
            current,
            &next,
            &request.transaction_id,
            &request.preconditions,
        )?,
    );
    source_fences.extend(
        super::procedural_feedback::runtime_skill_control::validate_transition(
            current,
            &next,
            &request.transaction_id,
            &request.preconditions,
            request.procedural_mutation_authority.as_ref(),
        )?,
    );
    procedural_tx_gate::validate_procedural_feedback_mutations(
        &effective_mutations,
        &request.preconditions,
        current,
        &next,
        request.procedural_mutation_authority.as_ref(),
        &source_fences,
    )?;
    let tx_image = DecodedTxImage::new(current, &next, &changed_json);
    if !request.procedural_authority_initialization
        && effective_mutations.iter().any(|mutation| matches!(mutation,
            StoreEngineMutation::PutJson { namespace, .. } | StoreEngineMutation::DeleteJson { namespace, .. }
                if namespace == super::procedural_selection::NAMESPACE))
    {
        return Err(Error::config("procedural_selection_authority", "ordinary transactions cannot mutate signing authority"));
    }
    let precondition_index = PreconditionIndex::new(&request.preconditions);
    for ((namespace, key), value) in &next.json {
        if namespace == super::procedural_selection::NAMESPACE
            && current.json.get(&(namespace.clone(), key.clone())) != Some(value)
            && (!request.procedural_authority_initialization
                || current.json.contains_key(&(namespace.clone(), key.clone()))
                || !precondition_index.has_absent(namespace, key))
        {
            return Err(Error::config(
                "procedural_selection_authority",
                "authority can only be created by Store preparation with absent CAS",
            ));
        }
    }
    if current.json.keys().any(|address| {
        address.0 == super::procedural_selection::NAMESPACE && !next.json.contains_key(address)
    }) {
        return Err(Error::config(
            "procedural_selection_authority",
            "authority cannot be deleted within a Store incarnation",
        ));
    }
    super::procedural_selection::validate_store_image(&next.json)?;
    super::procedural_selection::validate_new_intakes(
        &current.json,
        &next.json,
        request.procedural_intake_authority.as_ref(),
    )?;
    procedural_tx_gate::validate_procedural_application_ledgers(request, current, &next)?;

    // Protected Soul and Relationship Source namespaces require typed governed
    // authority and exact declaration matching raw requested mutations (so even
    // a raw DeleteJsonIfPresent on an absent key cannot bypass the gate).
    let is_protected_soul_namespace = |namespace: &str| {
        super::schema::is_subject_soul_protected_json_namespace(namespace)
            || super::schema::is_relationship_source_protected_json_namespace(namespace)
    };
    let mut requested_soul = BTreeMap::<(&str, &str), Option<&Value>>::new();
    for mutation in &request.mutations {
        let (namespace, key, value) = match mutation {
            StoreEngineMutation::PutJson {
                namespace,
                key,
                value,
            } => (namespace.as_str(), key.as_str(), Some(value)),
            StoreEngineMutation::DeleteJson { namespace, key }
            | StoreEngineMutation::DeleteJsonIfPresent { namespace, key, .. } => {
                (namespace.as_str(), key.as_str(), None)
            }
            _ => continue,
        };
        if is_protected_soul_namespace(namespace)
            && requested_soul.insert((namespace, key), value).is_some()
        {
            return Err(Error::config_code(
                "memory_write_transaction_subject_soul_authority_missing",
                "duplicate protected soul mutation key in one transaction",
            ));
        }
    }
    let mut declared_soul = BTreeMap::<(&str, &str), Option<&Value>>::new();
    for mutation in request
        .governed_batch
        .iter()
        .flat_map(|batch| &batch.mutations)
    {
        let (namespace, key, value) = match mutation {
            StoreMutation::PutJson {
                namespace,
                key,
                value,
                ..
            } => (namespace.as_str(), key.as_str(), Some(value)),
            StoreMutation::DeleteJson { namespace, key, .. } => {
                (namespace.as_str(), key.as_str(), None)
            }
            _ => continue,
        };
        if is_protected_soul_namespace(namespace)
            && declared_soul.insert((namespace, key), value).is_some()
        {
            return Err(Error::config_code(
                "memory_write_transaction_subject_soul_authority_missing",
                "duplicate declared protected soul mutation key in governed batch",
            ));
        }
    }
    let effective_soul_subset_ok = effective_mutations.iter().all(|mutation| {
        let (namespace, key, value) = match mutation {
            StoreEngineMutation::PutJson {
                namespace,
                key,
                value,
            } => (namespace.as_str(), key.as_str(), Some(value)),
            StoreEngineMutation::DeleteJson { namespace, key }
            | StoreEngineMutation::DeleteJsonIfPresent { namespace, key, .. } => {
                (namespace.as_str(), key.as_str(), None)
            }
            _ => return true,
        };
        !is_protected_soul_namespace(namespace)
            || requested_soul.get(&(namespace, key)) == Some(&value)
    });
    if (!requested_soul.is_empty() || !declared_soul.is_empty())
        && (request.subject_soul_authority.is_none()
            || requested_soul != declared_soul
            || !effective_soul_subset_ok
            || request
                .governed_batch
                .as_ref()
                .is_none_or(|batch| batch.transaction_id != request.transaction_id))
    {
        return Err(Error::config_code(
            "memory_write_transaction_subject_soul_authority_missing",
            "subject soul and relationship owners require typed governed transaction authority",
        ));
    }

    // Engine-level MOR pair invariant: receipts and authoritative audits are
    // append-only, cannot be deleted or overwritten, and must be written as
    // exact validated pairs (supports multi-pair v32 transcript transactions).
    {
        use bm_core::memory::{
            MemoryMutationAuditRecord, MemoryMutationReceipt, MEMORY_MUTATION_AUDIT_NAMESPACE,
            MEMORY_MUTATION_RECEIPT_NAMESPACE,
        };
        let mut receipt_puts = BTreeMap::<&str, &Value>::new();
        let mut audit_puts = BTreeMap::<&str, &Value>::new();
        for mutation in &request.mutations {
            match mutation {
                StoreEngineMutation::DeleteJson { namespace, .. }
                | StoreEngineMutation::DeleteJsonIfPresent { namespace, .. }
                    if matches!(
                        namespace.as_str(),
                        MEMORY_MUTATION_RECEIPT_NAMESPACE | MEMORY_MUTATION_AUDIT_NAMESPACE
                    ) =>
                {
                    return Err(Error::config_code(
                        "memory_mutation_operation_pair_invalid",
                        "mutation operation receipt and audit records cannot be deleted",
                    ));
                }
                StoreEngineMutation::PutJson {
                    namespace,
                    key,
                    value,
                } if namespace == MEMORY_MUTATION_RECEIPT_NAMESPACE => {
                    if receipt_puts.insert(key.as_str(), value).is_some() {
                        return Err(Error::config_code(
                            "memory_mutation_operation_pair_invalid",
                            "duplicate mutation receipt key in one transaction",
                        ));
                    }
                }
                StoreEngineMutation::PutJson {
                    namespace,
                    key,
                    value,
                } if namespace == MEMORY_MUTATION_AUDIT_NAMESPACE => {
                    if audit_puts.insert(key.as_str(), value).is_some() {
                        return Err(Error::config_code(
                            "memory_mutation_operation_pair_invalid",
                            "duplicate mutation audit key in one transaction",
                        ));
                    }
                }
                _ => {}
            }
        }
        if !receipt_puts.is_empty() || !audit_puts.is_empty() {
            if receipt_puts.len() != audit_puts.len() || !receipt_puts.keys().eq(audit_puts.keys())
            {
                return Err(Error::config_code(
                    "memory_mutation_operation_pair_invalid",
                    "mutation receipt and audit must be written as exact matching pairs",
                ));
            }
            for &key in receipt_puts.keys() {
                if current.json.contains_key(&(
                    MEMORY_MUTATION_RECEIPT_NAMESPACE.to_string(),
                    key.to_string(),
                )) || current
                    .json
                    .contains_key(&(MEMORY_MUTATION_AUDIT_NAMESPACE.to_string(), key.to_string()))
                {
                    return Err(Error::config_code(
                        "memory_mutation_operation_pair_invalid",
                        "mutation receipt and audit records are append-only and cannot be overwritten",
                    ));
                }
                let receipt = tx_image
                    .after_doc::<MemoryMutationReceipt>(
                        MEMORY_MUTATION_RECEIPT_NAMESPACE,
                        key,
                        |error| {
                            Error::config(
                                "memory_mutation_operation_pair_invalid",
                                error.to_string(),
                            )
                        },
                    )?
                    .ok_or_else(|| {
                        Error::config_code(
                            "memory_mutation_operation_pair_invalid",
                            "mutation receipt missing in transaction post-image",
                        )
                    })?;
                let audit = tx_image
                    .after_doc::<MemoryMutationAuditRecord>(
                        MEMORY_MUTATION_AUDIT_NAMESPACE,
                        key,
                        |error| {
                            Error::config(
                                "memory_mutation_operation_pair_invalid",
                                error.to_string(),
                            )
                        },
                    )?
                    .ok_or_else(|| {
                        Error::config_code(
                            "memory_mutation_operation_pair_invalid",
                            "mutation audit missing in transaction post-image",
                        )
                    })?;
                if receipt.identity.storage_key() != key {
                    return Err(Error::config_code(
                        "memory_mutation_operation_pair_invalid",
                        "mutation receipt key does not match operation identity",
                    ));
                }
                receipt.validate_pair_with_audit(&audit).map_err(|error| {
                    Error::config("memory_mutation_operation_pair_invalid", error.to_string())
                })?;
            }
        }
    }

    // A protected method post-image needs the exact declared operations, not
    // merely a nonempty metadata wrapper. Backend primitives cannot bypass the
    // shared method closure through absent or unrelated governed metadata.
    let is_method_namespace = |namespace: &str| {
        matches!(
            namespace,
            super::schema::AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE
                | super::schema::AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE
                | super::schema::AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE
                | super::schema::PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE
        )
    };
    let actual_methods = effective_mutations
        .iter()
        .filter_map(|mutation| {
            let (namespace, key, value) = match mutation {
                StoreEngineMutation::PutJson {
                    namespace,
                    key,
                    value,
                } => (namespace, key, Some(value)),
                StoreEngineMutation::DeleteJson { namespace, key }
                | StoreEngineMutation::DeleteJsonIfPresent { namespace, key, .. } => {
                    (namespace, key, None)
                }
                _ => return None,
            };
            is_method_namespace(namespace).then_some(((namespace, key), value))
        })
        .collect_btree_map();
    let declared_methods = request
        .governed_batch
        .iter()
        .flat_map(|batch| &batch.mutations)
        .filter_map(|mutation| {
            let (namespace, key, value) = match mutation {
                StoreMutation::PutJson {
                    namespace,
                    key,
                    value,
                    ..
                } => (namespace, key, Some(value)),
                StoreMutation::DeleteJson { namespace, key, .. } => (namespace, key, None),
                _ => return None,
            };
            is_method_namespace(namespace).then_some(((namespace, key), value))
        })
        .collect_btree_map();
    if (!actual_methods.is_empty() || !declared_methods.is_empty())
        && (actual_methods != declared_methods
            || request
                .governed_batch
                .as_ref()
                .is_none_or(|batch| batch.transaction_id != request.transaction_id))
    {
        return Err(Error::config(
            "method_transaction_authority",
            "method owners require their exact governed transaction closure",
        ));
    }
    if let Some(batch) = request.governed_batch.as_deref() {
        for mutation in &batch.mutations {
            if let crate::StoreMutation::PutJson {
                namespace,
                key,
                value,
                ..
            } = mutation
            {
                if namespace == bm_core::memory::LONG_TERM_CONTROL_REVISION_NAMESPACE
                    && current.json.get(&(namespace.clone(), key.clone())) != Some(value)
                {
                    let revision: bm_core::memory::LongTermMemoryControlRevision =
                        bm_core::compact_runtime::json::from_value_ref(value).map_err(|error| {
                            Error::config("long_term_control_authority", error.to_string())
                        })?;
                    if matches!(
                        revision.basis,
                        bm_core::memory::LongTermTransitionBasis::ExplicitControl
                    ) && !request
                        .long_term_control_authority
                        .as_ref()
                        .is_some_and(|authority| authority.authorizes(&revision))
                    {
                        return Err(Error::config(
                            "long_term_control_authority",
                            "explicit transition lacks exact runtime control authority",
                        ));
                    }
                }
            }
        }
        crate::store_internal::platform::validate_governed_transaction_post_image(
            batch,
            current,
            &next,
            &tx_image,
            request.graph_repair_authorized(),
            crate::store_internal::platform::GovernedTransactionPostImageLimits {
                long_term_retention: request.governed_long_term_retention_limit(),
                runtime_skill_owners: request.governed_runtime_skill_owner_limit(),
                agent_tool_experience: request.agent_tool_experience_budget(),
            },
            capacity,
        )?;
    }

    let current_touched_entries = current.json.len().saturating_add(current.blobs.len());
    let next_touched_entries = next.json.len().saturating_add(next.blobs.len());
    let kv_entries = context
        .usage
        .kv_entries
        .saturating_sub(current_touched_entries)
        .saturating_add(next_touched_entries);
    if kv_entries > capacity.kv_max_entries {
        return Err(store_budget_error(format!(
            "kv entries {} exceed {}",
            kv_entries, capacity.kv_max_entries
        )));
    }
    let current_touched_blob_bytes = current.blobs.values().map(Vec::len).sum::<usize>();
    let next_touched_blob_bytes = next.blobs.values().map(Vec::len).sum::<usize>();
    let blob_bytes = context
        .usage
        .blob_bytes
        .saturating_sub(current_touched_blob_bytes)
        .saturating_add(next_touched_blob_bytes);
    if blob_bytes > capacity.blob_max_bytes {
        return Err(store_budget_error(format!(
            "blob bytes {} exceed {}",
            blob_bytes, capacity.blob_max_bytes
        )));
    }
    let next_event_count = context.usage.event_count.saturating_add(event_ids.len());
    if next_event_count > capacity.event_log_max_items {
        return Err(store_budget_error(format!(
            "event log items {} exceed {}",
            next_event_count, capacity.event_log_max_items
        )));
    }

    let budget_report = backend_budget_report(
        admission,
        context.usage,
        kv_entries,
        blob_bytes,
        next_event_count,
    );
    Ok(StoreTransactionPlan {
        effective_mutations,
        report: StoreTransactionReport {
            transaction_id: request.transaction_id.clone(),
            changed_json: changed_json.len(),
            changed_blobs: changed_blobs.len(),
            learning_work_enqueued: new_semantic_job || !source_fences.is_empty(),
            appended_events: event_ids.len(),
            event_ids,
            budget_report,
        },
    })
}

#[cfg(test)]
mod tests;

mod dependency_addresses;
#[allow(unused_imports)]
use self::dependency_addresses::admit_scoped_projection_value;
#[allow(unused_imports)]
use self::dependency_addresses::backend_budget_report;
#[allow(unused_imports)]
use self::dependency_addresses::content_hash_from_bytes;
#[allow(unused_imports)]
use self::dependency_addresses::decode_typed_recall_manifest_scope;
#[allow(unused_imports)]
pub(crate) use self::dependency_addresses::event_matches_scoped_projection;
#[allow(unused_imports)]
pub(crate) use self::dependency_addresses::json_document_matches_scoped_projection;
#[allow(unused_imports)]
use self::dependency_addresses::materialize_conditional_mutations;
#[allow(unused_imports)]
pub(crate) use self::dependency_addresses::mutation_event_id;
#[allow(unused_imports)]
pub(crate) use self::dependency_addresses::read_bounded_known_keys_from_parts;
#[cfg(feature = "nonproduction-replay-harness")]
#[allow(unused_imports)]
pub(crate) use self::dependency_addresses::read_consistent_from_state;
#[allow(unused_imports)]
pub(crate) use self::dependency_addresses::read_json_known_keys_exact;
#[allow(unused_imports)]
pub(crate) use self::dependency_addresses::read_scoped_projection_from_parts;
#[allow(unused_imports)]
use self::dependency_addresses::scoped_manifest_dependency_addresses;
#[allow(unused_imports)]
pub(crate) use self::dependency_addresses::scoped_projection_dependency_addresses;
#[allow(unused_imports)]
pub(crate) use self::dependency_addresses::scoped_projection_json_addresses;
#[allow(unused_imports)]
use self::dependency_addresses::scoped_projection_receipt;
#[allow(unused_imports)]
pub(crate) use self::dependency_addresses::scoped_projection_root_addresses;
#[allow(unused_imports)]
use self::dependency_addresses::scoped_relationship_dependency_addresses;
#[allow(unused_imports)]
use self::dependency_addresses::scoped_transcript_query_dependency_addresses;
#[allow(unused_imports)]
use self::dependency_addresses::scoped_typed_recall_index_addresses;
#[allow(unused_imports)]
use self::dependency_addresses::typed_recall_manifest_entries_for_scope;
#[allow(unused_imports)]
use self::dependency_addresses::validate_recall_owner_namespace;
#[cfg(feature = "nonproduction-replay-harness")]
#[allow(unused_imports)]
pub(crate) use self::dependency_addresses::validate_restore_post_image_blob_bytes;
#[allow(unused_imports)]
pub(crate) use self::dependency_addresses::validate_scoped_recall_manifest_documents;
#[allow(unused_imports)]
pub(crate) use self::dependency_addresses::validate_snapshot_recall_manifest_documents;
#[allow(unused_imports)]
pub(crate) use self::dependency_addresses::validate_typed_recall_manifest_closure;
#[cfg(feature = "sqlite-store")]
pub(crate) use self::dependency_addresses::{is_recall_manifest, verify_recall_manifest};
#[cfg(not(target_os = "espidf"))]
pub(crate) use dependency_addresses::{
    scoped_projection_from_addresses, scoped_projection_json_addresses_with_admission, ScopedRowUse,
};
mod index_closure;
#[allow(unused_imports)]
use self::index_closure::bounded_serialized_len;
#[allow(unused_imports)]
use self::index_closure::immutable_read_session_receipt;
#[allow(unused_imports)]
use self::index_closure::known_key_read_receipt;
#[allow(unused_imports)]
use self::index_closure::reject_duplicate_known_keys;
#[allow(unused_imports)]
use self::index_closure::reject_duplicate_mutation;
#[allow(unused_imports)]
use self::index_closure::scoped_graph_dependency_addresses;
#[allow(unused_imports)]
use self::index_closure::serialized_json_len;
#[allow(unused_imports)]
pub(crate) use self::index_closure::serialized_len;
#[allow(unused_imports)]
use self::index_closure::update_read_digest;
#[allow(unused_imports)]
use self::index_closure::validate_blob_preconditions;
pub(crate) use self::index_closure::validate_control_plane_manifest_set;
#[allow(unused_imports)]
use self::index_closure::validate_preconditions;
#[allow(unused_imports)]
pub(crate) use self::index_closure::validate_scoped_control_plane_documents;
#[allow(unused_imports)]
pub(crate) use self::index_closure::validate_scoped_projection_post_image;
#[allow(unused_imports)]
pub(crate) use self::index_closure::PreconditionIndex;
