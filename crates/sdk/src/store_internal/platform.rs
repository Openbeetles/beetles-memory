#![allow(unused_imports)]
mod thick_search_and_evidence;

use thick_search_and_evidence::{
    validate_evidence_source_ref_post_image, validate_snapshot_evidence_documents,
    TRANSCRIPT_OPEN_CLOSURE_NAMESPACES,
};

#[cfg(not(feature = "target-esp"))]
mod factual_snapshot;
mod retired_store_bridges;
mod task_stores;
mod unified_transcript_ops;
pub(super) mod withdrawal;
pub use self::unified_transcript_ops::{
    V32AppendTurnItemsReport, V32BeginTurnReport, V32DeleteRawReport, V32FinishTurnReport,
    V32TransitionLifecycleReport,
};
const GRAPH_NAMESPACES: [&str; 9] = [
    MEMORY_GRAPH_MANIFEST_NAMESPACE,
    MEMORY_GRAPH_REVISION_NAMESPACE,
    MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE,
    MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE,
    MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE,
    MEMORY_GRAPH_INDEX_NAMESPACE,
    MEMORY_GRAPH_NODE_NAMESPACE,
    MEMORY_GRAPH_EDGE_NAMESPACE,
    MEMORY_GRAPH_BACKLINK_NAMESPACE,
];
#[cfg_attr(
    feature = "target-esp",
    path = "platform/graph_facet_post_image_esp.rs"
)]
mod graph_facet_post_image;
#[cfg(not(feature = "target-esp"))]
use factual_snapshot::validate_complete_snapshot_facet_graph_closure;
#[cfg(all(feature = "sqlite-store", not(feature = "target-esp")))]
pub(crate) use factual_snapshot::{
    factual_subjects, validate_snapshot_topology, FactualSnapshotAuthority,
};
#[cfg(feature = "target-esp")]
use graph_facet_post_image::validate_complete_snapshot_facet_graph_closure;

use graph_facet_post_image::{
    graph_effect_event_scope, graph_transaction_scopes, is_graph_namespace,
    validate_facet_post_image, validate_governed_owner_facet_closure,
    validate_graph_manifest_closure, validate_graph_post_image,
};

#[allow(unused_imports)]
use bm_core::compact_runtime::CompactBTreeExt;

#[allow(unused_imports)]
use bm_core::compact_runtime::CompactSortExt;

use std::collections::{BTreeMap, BTreeSet, HashSet};

use std::path::Path;

use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};

use std::sync::{Arc, Mutex};

use std::time::{SystemTime, UNIX_EPOCH};

use super::unified_transcript::{
    CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE, CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE,
    CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
};
pub(crate) mod scoped_projection_source;

use bm_core::agent::{ActiveWorkRecord, ActiveWorkStore};

#[cfg(feature = "nonproduction-replay-harness")]
use bm_core::budget::{BenchmarkStoreCapacityExtension, StoreRuntimeBudget};

use bm_core::budget::{GovernedStateRuntimeBudget, RuntimeBudgetAuthority, RuntimeBudgetReport};

use bm_core::memory::*;

use bm_core::platform::{MemorySystemKind, Platform, SkillMetaStore, SkillStorage, StateFs};

use bm_core::resource::RuntimeResourceProbe;

use bm_core::runtime::{
    RuntimeLifecycleEffect, RuntimeLifecycleEvent, RuntimeLifecycleEventKind,
    RuntimeLifecycleEventSink, RuntimeLifecycleOperation, RuntimeLifecycleTrigger,
};

use bm_core::skills::{
    runtime_skill_scope_manifest_key, RuntimeSkillOwnerBinding, RuntimeSkillOwnerRecord,
    RuntimeSkillOwningScope, RuntimeSkillScopeManifest,
};

use bm_core::task::{normalize_task_item, TaskItem, TaskQuery, TaskStore};

use bm_core::task_execution::{
    TaskArtifactRecord, TaskArtifactStore, TaskLearningRecord, TaskLearningStore, TaskRunRecord,
    TaskRunStore,
};

use bm_core::{Error, Result};

use serde::de::DeserializeOwned;

use serde::{Deserialize, Serialize};

use sha2::{Digest, Sha256};

use crate::store_internal::config::{open_runtime_budget_authority, resolve_store_capacity};

use crate::store_internal::recall_index::{
    decode_typed_recall_index, next_entry_revision, remove_recall_index_address,
    replace_recall_index_address, ActiveTaskRunByChatIndex, ArchiveRecallAddress,
    ContinuityCapsuleScopeIndex, ConversationRecallManifest, ConversationTranscriptAuxManifest,
    ConversationTranscriptPageIndex, RecallIndexAddress, RecallIndexAddressKind,
    TaskLearningByChatIndex, TypedRecallIndex, ACTIVE_TASK_RUN_BY_CHAT_INDEX_NAMESPACE,
    ARCHIVE_RECALL_ADDRESS_NAMESPACE, CONTINUITY_CAPSULE_SCOPE_INDEX_NAMESPACE,
    CONVERSATION_RECALL_MANIFEST_NAMESPACE, CONVERSATION_TRANSCRIPT_AUX_MANIFEST_NAMESPACE,
    CONVERSATION_TRANSCRIPT_PAGE_NAMESPACE, CONVERSATION_TRANSCRIPT_PAGE_SIZE,
    TASK_LEARNING_BY_CHAT_INDEX_NAMESPACE,
};

use crate::store_internal::recall_read::{
    RecallImmutableReadContext, RecallReadSetClosureEvidence,
};

use crate::store_internal::schema::{
    admit_store_json_address, admit_store_json_document, classify_store_blob_address,
    control_plane_scope_manifest_key, governed_evidence_source_claim_manifest_key,
    recall_owner_scope_binding_key, store_memory_space_archive_json_namespaces,
    ControlPlaneScopeEntry, ControlPlaneScopeManifest, GovernedEvidenceSourceClaimManifest,
    RecallOwnerScopeBinding, StoreAddressAdmission, StoreBlobDecoderKind, StoreJsonDecoderKind,
    CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE, GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE,
    PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE, PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
    PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE, RECALL_OWNER_SCOPE_BINDING_NAMESPACE,
};

#[cfg(feature = "nonproduction-replay-harness")]
use crate::store_internal::schema::{store_blob_namespaces, store_json_namespaces};

#[cfg(feature = "sqlite-store")]
use crate::store_internal::sqlite::SqliteStoreEngine;

use crate::store_internal::subject_soul::{
    build_subject_soul_open_certificate, validate_subject_soul_open_snapshot,
    StoreOpenClosureCertificate, SubjectSoulStoreMutationAuthority,
};

use crate::store_internal::transaction::{
    read_governed_evidence_exact_in_session, BackendTransactionState,
    ConditionalDeleteEventTemplate, GraphRepairAuthority, StoreAdmissionAuthority,
    StoreGovernedEvidenceExactReadRequest, StoreGovernedEvidenceExactReadResult,
};

use crate::store_internal::transcript_query::{
    catalog_head_key, catalog_state_key, decode_cursor, encode_cursor, keyring_key,
    message_locators, search_message_manifest_key, term_digest,
    transcript_query_namespace_is_derived, TranscriptCatalogState, TranscriptQueryCursorClaimsV1,
    TranscriptQueryKeyringV1, TRANSCRIPT_CATALOG_HEAD_NAMESPACE,
    TRANSCRIPT_CATALOG_STATE_NAMESPACE, TRANSCRIPT_QUERY_INDEX_SCHEMA_VERSION,
    TRANSCRIPT_QUERY_KEYRING_NAMESPACE,
};

pub(crate) struct RecallImmutableReadSessionOutcome<T> {
    pub(crate) output: T,
    pub(crate) receipt: StoreReadReceipt,
    pub(crate) read_set: RecallReadSetClosureEvidence,
    pub(crate) session_open_count: u64,
    pub(crate) receipt_count: u64,
}

use crate::{
    enforce_event_key_budget, enforce_logical_key_budget, store_budget_error,
    store_internal::embedded::EmbeddedStoreEngine, MemoryStoreEvent, MemoryStoreEventKind,
    StoreBackendConfig, StoreBackendKind, StoreBlobPrecondition, StoreCapacityBudget, StoreEngine,
    StoreEngineMutation, StoreEventLog, StoreEventScope, StoreJsonPrecondition,
    StoreMetricEventSourceRead, StoreMutation, StoreMutationBatch, StoreMutationBatchReport,
    StoreOpenReport, StoreReadReceipt, StoreRepairReport, StoreSchemaManifest,
    StoreScopedProjectionReplaceReport, StoreScopedProjectionReplaceRequest,
    StoreScopedProjectionRequest, StoreScopedProjectionScope, StoreSnapshot, StoreSnapshotJsonDoc,
    StoreTransactionAdmission, StoreTransactionRequest, STORE_SCHEMA_ID, STORE_SCHEMA_VERSION,
};

#[cfg(feature = "nonproduction-replay-harness")]
use crate::{StoreSnapshotBlob, StoreSnapshotExportReport, StoreSnapshotImportReport};

static EVENT_SEQUENCE: AtomicU64 = AtomicU64::new(1);

type RecallIndexMutationPlan = (
    &'static str,
    String,
    serde_json::Value,
    Option<serde_json::Value>,
);

struct RecallIntakePreconditions {
    json: Vec<StoreJsonPrecondition>,
    blobs: Vec<StoreBlobPrecondition>,
}

/// SDK-private physical owner plan assembled before one governed Store commit.
///
/// Core self-runtime effects are deliberately not accepted here: SDK runtime owns
/// the effect-to-owner routing, while Store owns physical addresses, recall-index
/// post-images, and optimistic preconditions.
#[derive(Clone, Debug, Default)]
pub(crate) struct StoreOwnerMutationPlan {
    pub(crate) mutations: Vec<StoreMutation>,
    pub(crate) preconditions: Vec<StoreJsonPrecondition>,
    pub(crate) blob_preconditions: Vec<StoreBlobPrecondition>,
}

impl StoreOwnerMutationPlan {
    pub(crate) fn into_parts(
        self,
    ) -> (
        Vec<StoreMutation>,
        Vec<StoreJsonPrecondition>,
        Vec<StoreBlobPrecondition>,
    ) {
        (self.mutations, self.preconditions, self.blob_preconditions)
    }
}

pub(crate) fn canonical_subject_soul_full_intent_digest(
    core_intent_digest: &str,
    additional_mutations: &[StoreMutation],
    additional_preconditions: &[StoreJsonPrecondition],
    additional_blob_preconditions: &[StoreBlobPrecondition],
) -> Result<String> {
    let canonical_core = core_intent_digest.len() == 64
        && core_intent_digest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
    if !canonical_core {
        return Err(Error::invalid_input(
            "subject_soul_full_intent_digest",
            "Core intent digest must be canonical lowercase hex without a prefix",
        ));
    }
    if additional_mutations.is_empty()
        && additional_preconditions.is_empty()
        && additional_blob_preconditions.is_empty()
    {
        return Ok(core_intent_digest.to_string());
    }
    fn canonical_parts<T: Serialize>(values: &[T]) -> Result<Vec<Vec<u8>>> {
        let mut parts = values
            .iter()
            .map(|value| {
                bm_core::compact_runtime::json::to_vec(value).map_err(|error| {
                    Error::config("subject_soul_full_intent_digest", error.to_string())
                })
            })
            .collect::<Result<Vec<_>>>()?;
        parts.compact_sort();
        Ok(parts)
    }
    let mut hasher = Sha256::new();
    for part in [
        b"beetle_memory_subject_soul_full_intent_v1".as_slice(),
        core_intent_digest.as_bytes(),
    ] {
        hasher.update((part.len() as u64).to_be_bytes());
        hasher.update(part);
    }
    for group in [
        canonical_parts(additional_mutations)?,
        canonical_parts(additional_preconditions)?,
        canonical_parts(additional_blob_preconditions)?,
    ] {
        hasher.update((group.len() as u64).to_be_bytes());
        for part in group {
            hasher.update((part.len() as u64).to_be_bytes());
            hasher.update(part);
        }
    }
    Ok(format!("{:x}", hasher.finalize()))
}

fn push_exact_json_precondition(
    preconditions: &mut Vec<StoreJsonPrecondition>,
    namespace: &str,
    key: &str,
    before: Option<serde_json::Value>,
) -> Result<()> {
    let next = match before {
        Some(value) => StoreJsonPrecondition::Exact {
            namespace: namespace.to_string(),
            key: key.to_string(),
            value,
        },
        None => StoreJsonPrecondition::Absent {
            namespace: namespace.to_string(),
            key: key.to_string(),
        },
    };
    if let Some(existing) = preconditions
        .iter()
        .find(|precondition| precondition.exact_address() == Some((namespace, key)))
    {
        if existing != &next {
            return Err(Error::conflict(
                "store_owner_mutation_plan",
                format!("conflicting owner preconditions for {namespace}/{key}"),
            ));
        }
        return Ok(());
    }
    preconditions.push(next);
    Ok(())
}

fn blob_precondition(namespace: &str, key: &str, before: Option<&[u8]>) -> StoreBlobPrecondition {
    match before {
        Some(value) => StoreBlobPrecondition::ExactDigest {
            namespace: namespace.to_string(),
            key: key.to_string(),
            content_digest: format!("sha256:{:x}", Sha256::digest(value)),
        },
        None => StoreBlobPrecondition::Absent {
            namespace: namespace.to_string(),
            key: key.to_string(),
        },
    }
}

pub(crate) const GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE: &str = "governed_evidence_documents";

pub(crate) const GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE: &str = "governed_evidence_source_refs";

#[derive(Clone, Debug)]
pub(crate) struct StoreMutationOperationPlan {
    business_result: Option<bm_core::memory::MemoryMutationBusinessResult>,
    identity: MemoryMutationOperationIdentity,
    intent_digest: String,
    effect: MemoryMutationEffect,
    changed_count: u64,
    actor_subject_id: String,
    committed_at_unix_secs: u64,
    transaction_id: String,
    subject_soul_authority: Option<SubjectSoulStoreMutationAuthority>,
    long_term_control_authority: Option<crate::runtime::LongTermControlAuthorization>,
    procedural_mutation_authority:
        Option<super::procedural_feedback::ProceduralMutationAuthorization>,
}

impl StoreMutationOperationPlan {
    pub(crate) fn with_business_result(
        mut self,
        result: bm_core::memory::MemoryMutationBusinessResult,
    ) -> Self {
        self.business_result = Some(result);
        self
    }

    pub(crate) fn business_result(&self) -> Option<&bm_core::memory::MemoryMutationBusinessResult> {
        self.business_result.as_ref()
    }

    pub(crate) fn with_long_term_control_authority(
        mut self,
        authority: Option<crate::runtime::LongTermControlAuthorization>,
    ) -> Self {
        self.long_term_control_authority = authority;
        self
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        identity: MemoryMutationOperationIdentity,
        intent_digest: impl Into<String>,
        effect: MemoryMutationEffect,
        changed_count: usize,
        actor_subject_id: impl Into<String>,
        committed_at_unix_secs: u64,
    ) -> Result<Self> {
        let intent_digest = intent_digest.into();
        let actor_subject_id = actor_subject_id.into();
        let changed_count = u64::try_from(changed_count).map_err(|_| {
            Error::invalid_input(
                "memory_mutation_operation_plan",
                "changed_count exceeds the durable receipt width",
            )
        })?;
        let transaction_id = mutation_operation_transaction_id(&identity, &intent_digest);
        MemoryMutationAuditRecord::new(
            identity.clone(),
            &intent_digest,
            "sha256:0000000000000000000000000000000000000000000000000000000000000000",
            &transaction_id,
            effect,
            usize::try_from(changed_count).map_err(|_| {
                Error::invalid_input(
                    "memory_mutation_operation_plan",
                    "changed_count cannot be represented by this process",
                )
            })?,
            &actor_subject_id,
            committed_at_unix_secs,
        )?;
        Ok(Self {
            identity,
            intent_digest,
            effect,
            changed_count,
            actor_subject_id,
            committed_at_unix_secs,
            transaction_id,
            subject_soul_authority: None,
            business_result: None,
            long_term_control_authority: None,
            procedural_mutation_authority: None,
        })
    }

    pub(crate) fn transaction_id(&self) -> &str {
        &self.transaction_id
    }

    pub(crate) fn identity(&self) -> &MemoryMutationOperationIdentity {
        &self.identity
    }

    pub(crate) fn intent_digest(&self) -> &str {
        &self.intent_digest
    }

    #[cfg_attr(feature = "target-esp", allow(dead_code))]
    pub(crate) fn procedural_mutation_authority(
        &self,
    ) -> Option<&super::procedural_feedback::ProceduralMutationAuthorization> {
        self.procedural_mutation_authority.as_ref()
    }

    pub(crate) fn authorize_subject_soul(
        mut self,
        authority: SubjectSoulStoreMutationAuthority,
    ) -> Self {
        self.subject_soul_authority = Some(authority);
        self
    }

    #[cfg_attr(feature = "target-esp", allow(dead_code))]
    pub(crate) fn authorize_procedural_producer(
        mut self,
        authority: super::procedural_feedback::ProceduralProducerControlAuthorization,
    ) -> Self {
        self.procedural_mutation_authority = Some(
            super::procedural_feedback::ProceduralMutationAuthorization::ProducerControl(Box::new(
                authority,
            )),
        );
        self
    }

    #[cfg_attr(feature = "target-esp", allow(dead_code))]
    pub(crate) fn authorize_procedural_reconciliation(
        mut self,
        authority: super::procedural_feedback::ProceduralReconciliationAuthorization,
    ) -> Self {
        self.procedural_mutation_authority = Some(
            super::procedural_feedback::ProceduralMutationAuthorization::Reconciliation(Box::new(
                authority,
            )),
        );
        self
    }

    pub(super) fn bind_subject_soul_transaction(
        mut self,
        transaction_id: impl Into<String>,
        authority: SubjectSoulStoreMutationAuthority,
    ) -> Self {
        self.transaction_id = transaction_id.into();
        self.subject_soul_authority = Some(authority);
        self
    }

    fn subject_soul_authorized(&self) -> bool {
        self.subject_soul_authority.is_some()
    }

    fn subject_soul_authority(&self) -> Option<&SubjectSoulStoreMutationAuthority> {
        self.subject_soul_authority.as_ref()
    }
}

#[derive(Clone, Debug)]
pub(crate) struct StoreMutationOperationPreflight {
    pub(crate) identity: MemoryMutationOperationIdentity,
    pub(crate) intent_digest: String,
}

impl StoreMutationOperationPreflight {
    pub(crate) fn new(
        identity: MemoryMutationOperationIdentity,
        intent_digest: impl Into<String>,
    ) -> Result<Self> {
        let intent_digest = intent_digest.into();
        identity.validate_contract()?;
        if intent_digest.trim().is_empty() {
            return Err(Error::invalid_input(
                "memory_mutation_operation_intent",
                "intent_digest must not be empty",
            ));
        }
        Ok(Self {
            identity,
            intent_digest,
        })
    }
}

#[derive(Clone, Debug)]
pub(crate) enum StoreMutationOperationOutcome {
    Committed {
        receipt: MemoryMutationReceipt,
        report: StoreMutationBatchReport,
    },
    Replayed {
        receipt: MemoryMutationReceipt,
    },
}

pub(crate) struct StoreOpenPreflight {
    capacity: StoreCapacityBudget,
    governed_state_budget: GovernedStateRuntimeBudget,
    required_open_event: MemoryStoreEvent,
    clean_read_only_mount: bool,
    #[cfg(feature = "sqlite-store")]
    sqlite_sample: (
        Arc<RuntimeBudgetAuthority>,
        String,
        super::sqlite_capacity_sample::SqliteWriteSample,
    ),
}

impl StoreOpenPreflight {
    fn new(
        capacity: StoreCapacityBudget,
        preparation: &StorePlatformPreparation,
        required_open_event: MemoryStoreEvent,
    ) -> Self {
        Self {
            capacity,
            governed_state_budget: preparation.runtime_budget.governed_state_budget,
            required_open_event,
            clean_read_only_mount: preparation.config.backend == StoreBackendKind::Sqlite
                && preparation
                    .runtime_budget
                    .resource_snapshot
                    .sampled_store_file_bytes
                    .is_some_and(|size| size > 0)
                && preparation
                    .runtime_budget
                    .filesystem_headroom
                    .is_none_or(|space| space.writable_growth_bytes == 0),
            #[cfg(feature = "sqlite-store")]
            sqlite_sample: (
                Arc::clone(&preparation.runtime_budget_authority),
                preparation.report_id.clone(),
                super::sqlite_capacity_sample::SqliteWriteSample::from_report(
                    &preparation.runtime_budget,
                ),
            ),
        }
    }

    #[cfg(all(feature = "sqlite-store", feature = "nonproduction-replay-harness"))]
    pub(crate) fn for_nonproduction_harness(
        config: &StoreBackendConfig,
        capacity: StoreCapacityBudget,
    ) -> Result<Self> {
        let preparation = StorePlatformPreparation::prepare(config.clone(), None)?;
        Ok(Self::new(
            capacity,
            &preparation,
            build_runtime_event(config, "open", current_unix_secs()),
        ))
    }

    pub(crate) fn capacity(&self) -> StoreCapacityBudget {
        self.capacity
    }

    #[cfg(feature = "sqlite-store")]
    pub(crate) fn sqlite_growth_budget(
        &self,
        current_main_bytes: u64,
        allocation_unit_bytes: u64,
    ) -> Result<Option<u64>> {
        let (owner, report_id, sample) = &self.sqlite_sample;
        owner.validate_cached_admission(report_id, current_unix_secs())?;
        sample
            .remaining(current_main_bytes, allocation_unit_bytes)
            .map(Some)
    }

    #[cfg(feature = "sqlite-store")]
    pub(crate) fn sqlite_recovery_available_bytes(&self) -> Result<u64> {
        let (authority, id, sample) = &self.sqlite_sample;
        authority.validate_cached_admission(id, current_unix_secs())?;
        // A cold journal needs no replay space. With no observed reserve the
        // VFS may inspect it, while every actual hot-page rewrite is refused.
        Ok(sample.recovery_available_bytes.unwrap_or(0))
    }

    pub(crate) fn admit_snapshot(
        &self,
        snapshot: &StoreSnapshot,
        stage: &'static str,
    ) -> Result<()> {
        self.admit_snapshot_with_budget(snapshot, self.capacity, stage)
    }

    pub(crate) fn admit_snapshot_with_budget(
        &self,
        snapshot: &StoreSnapshot,
        budget: StoreCapacityBudget,
        stage: &'static str,
    ) -> Result<()> {
        if !self.clean_read_only_mount && snapshot.events.len() >= budget.event_log_max_items {
            return Err(Error::config(
                stage,
                format!(
                    "existing store event count {} leaves no capacity for the required open event",
                    snapshot.events.len()
                ),
            ));
        }
        if !self.clean_read_only_mount {
            enforce_event_key_budget(budget, &self.required_open_event, stage)?;
        }
        validate_snapshot_import_contract(snapshot, &self.governed_state_budget, budget)
            .and_then(|_| validate_subject_soul_open_snapshot(snapshot).map(|_| ()))
            .and_then(|_| enforce_snapshot_logical_budget(budget, snapshot))
            .map_err(|error| Error::config(stage, error.to_string()))
    }
}

#[derive(Clone)]
pub struct StorePlatform {
    subject_authority: Option<Arc<bm_core::memory::authorization::SubjectAuthorityRoot>>,
    config: StoreBackendConfig,
    capacity: StoreCapacityBudget,
    engine: Arc<dyn StoreEngine>,
    transaction_mutex: Arc<Mutex<()>>,
    pub(crate) learning_wake_registry: Arc<crate::learning_wake::LearningWakeRegistry>,
    pub(crate) governance_current_binding: Arc<Mutex<Option<PostTurnGovernanceExecutionBindingV1>>>,
    mounted_engine_id: usize,
    schema_manifest: StoreSchemaManifest,
    open_report: StoreOpenReport,
    pub(crate) mount_cursor_seed: Arc<query_keyring::MountCursorSeed>,
    runtime_budget_authority: Arc<RuntimeBudgetAuthority>,
    subject_soul_open_closure_certificate: Arc<StoreOpenClosureCertificate>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct StoreMemorySpaceProjectionReport {
    pub omitted_private_entries: usize,
    pub operation_capacity: StoreCapacityBudget,
    pub max_retained_long_term_revisions_per_owner: usize,
}

#[cfg(feature = "sqlite-store")]
mod archive_stream;
mod atomic_write;
#[cfg(not(feature = "target-esp"))]
mod retirement_inventory;
pub(super) mod subject_authority;

struct StoreBatchEventContext<'a> {
    batch: &'a StoreMutationBatch,
    event_scope: StoreEventScope,
    transaction_timestamp: u64,
    kind: MemoryStoreEventKind,
    plane: &'a str,
    record_key: &'a str,
}

#[derive(Clone, Copy)]
struct StoreCommitPreconditions<'a> {
    json: &'a [StoreJsonPrecondition],
    blobs: &'a [StoreBlobPrecondition],
    long_term_control_authority: Option<&'a crate::runtime::LongTermControlAuthorization>,
}

impl<'a> StoreCommitPreconditions<'a> {
    pub(super) const fn new(
        json: &'a [StoreJsonPrecondition],
        blobs: &'a [StoreBlobPrecondition],
    ) -> Self {
        Self {
            json,
            blobs,
            long_term_control_authority: None,
        }
    }
}

pub(crate) struct StorePlatformPreparation {
    config: StoreBackendConfig,
    runtime_budget_authority: Arc<RuntimeBudgetAuthority>,
    runtime_budget: RuntimeBudgetReport,
    report_id: String,
    probe_source: bm_core::resource::RuntimeResourceProbeSource,
    store_medium: bm_core::budget::RuntimeStoreMedium,
    consumption: Arc<AtomicU8>,
}

impl StorePlatformPreparation {
    fn prepare(
        config: StoreBackendConfig,
        firmware_probe: Option<Arc<dyn RuntimeResourceProbe>>,
    ) -> Result<Self> {
        Self::prepare_at(config, firmware_probe, current_unix_secs())
    }

    fn prepare_at(
        config: StoreBackendConfig,
        firmware_probe: Option<Arc<dyn RuntimeResourceProbe>>,
        now_secs: u64,
    ) -> Result<Self> {
        let runtime_budget_authority = Arc::new(open_runtime_budget_authority(
            &config,
            firmware_probe,
            now_secs,
        )?);
        let runtime_budget = runtime_budget_authority.current_report(now_secs);
        if runtime_budget.resource_snapshot.stale
            || runtime_budget.resource_snapshot.is_expired(now_secs)
        {
            return Err(Error::config(
                "store_prepare_admission",
                "prepared store requires a fresh runtime budget report",
            ));
        }
        Ok(Self {
            config,
            runtime_budget_authority,
            report_id: runtime_budget.report_id.clone(),
            probe_source: runtime_budget.resource_snapshot.source,
            store_medium: runtime_budget.store_medium,
            runtime_budget,
            consumption: Arc::new(AtomicU8::new(0)),
        })
    }

    fn consume(&self) -> Result<()> {
        self.consumption
            .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
            .map(|_| ())
            .map_err(|_| {
                Error::config(
                    "store_prepared_admission_consumed",
                    "prepared store admission is a one-shot capability and was already consumed",
                )
            })
    }

    #[cfg(test)]
    fn duplicate_for_consumption_contract_test(&self) -> Self {
        Self {
            config: self.config.clone(),
            runtime_budget_authority: Arc::clone(&self.runtime_budget_authority),
            runtime_budget: self.runtime_budget.clone(),
            report_id: self.report_id.clone(),
            probe_source: self.probe_source,
            store_medium: self.store_medium,
            consumption: Arc::clone(&self.consumption),
        }
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    pub(crate) fn runtime_budget(&self) -> &RuntimeBudgetReport {
        &self.runtime_budget
    }

    fn open(self) -> Result<(StorePlatform, StoreOpenReport)> {
        let capacity = resolve_store_capacity(&self.runtime_budget_authority)?;
        StorePlatform::open_prepared_at(self, capacity, current_unix_secs())
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    pub(crate) fn open_with_benchmark_store_capacity(
        self,
        capacity: StoreRuntimeBudget,
    ) -> Result<StorePlatform> {
        let extension = BenchmarkStoreCapacityExtension::try_new(&self.runtime_budget, capacity)?;
        StorePlatform::open_prepared_at(
            self,
            StoreCapacityBudget::from_runtime_budget(extension.capacity()),
            current_unix_secs(),
        )
        .map(|(platform, _report)| platform)
    }
}

#[derive(Clone)]
pub(crate) struct ScopedLongTermMemoryStore {
    platform: StorePlatform,
    memory_space_id: String,
    factual_owner_id: String,
}

#[derive(Clone)]
pub(crate) struct ScopedLongTermMemoryControlReadStore {
    platform: StorePlatform,
    memory_space_id: String,
    control_owner_id: String,
}

fn push_continuity_snapshot_json_write<T: Serialize>(
    mutations: &mut Vec<StoreMutation>,
    preconditions: &mut Vec<StoreJsonPrecondition>,
    namespace: &str,
    key: &str,
    observed: Option<&T>,
    next: &T,
) -> Result<()> {
    let observed = observed
        .map(bm_core::compact_runtime::json::to_value)
        .transpose()
        .map_err(|error| Error::config("continuity_snapshot_import_plan", error.to_string()))?;
    preconditions.push(match observed {
        Some(value) => StoreJsonPrecondition::Exact {
            namespace: namespace.to_string(),
            key: key.to_string(),
            value,
        },
        None => StoreJsonPrecondition::Absent {
            namespace: namespace.to_string(),
            key: key.to_string(),
        },
    });
    mutations.push(StoreMutation::PutJson {
        namespace: namespace.to_string(),
        key: key.to_string(),
        value: bm_core::compact_runtime::json::to_value(next)
            .map_err(|error| Error::config("continuity_snapshot_import_plan", error.to_string()))?,
        event_kind: MemoryStoreEventKind::MemoryWrite,
        plane: namespace.to_string(),
        record_key: key.to_string(),
    });
    Ok(())
}

#[cfg(all(test, not(feature = "target-esp")))]
mod tests;

mod archive_scope;
pub(crate) mod compaction;
mod continuity_capsules;
pub(crate) use continuity_capsules::{
    continuity_capsule_owner_key, continuity_capsule_owner_prefix,
    validate_continuity_capsule_collection, StoredContinuityCapsule,
};
mod evidence_plane;
pub(crate) mod governance_snapshot;
mod recall_owner_bindings;
mod store_mutation_ops;
mod store_session_ops;
pub(crate) mod transcript_page;
#[allow(unused_imports)]
use self::evidence_plane::append_mutation_operation_records;
#[allow(unused_imports)]
use self::evidence_plane::canonical_mutation_operation_digest;
#[allow(unused_imports)]
use self::evidence_plane::mutation_operation_transaction_id;
#[allow(unused_imports)]
use self::evidence_plane::validate_mutation_operation_closure;
#[allow(unused_imports)]
use self::evidence_plane::validate_protected_json_mutation_preconditions;
#[allow(unused_imports)]
use self::evidence_plane::validate_subject_soul_mutation_root_preconditions;
mod governed_write_plane;
#[allow(unused_imports)]
use self::governed_write_plane::batch_withdraws_transcript_sources;
#[allow(unused_imports)]
use self::governed_write_plane::evidence_owner_before_document_for_scope;
#[allow(unused_imports)]
use self::governed_write_plane::evidence_owner_document_for_mutation;
#[allow(unused_imports)]
use self::governed_write_plane::expected_blob_owner_recall_root;
#[allow(unused_imports)]
use self::governed_write_plane::expected_json_owner_recall_roots;
#[allow(unused_imports)]
use self::governed_write_plane::factual_source_from_image;
#[allow(unused_imports)]
pub(super) use self::governed_write_plane::project_long_term_evidence_from_image;
#[allow(unused_imports)]
use self::governed_write_plane::recall_index_namespace_for_blob_owner;
#[allow(unused_imports)]
use self::governed_write_plane::recall_index_namespace_for_json_owner;
#[allow(unused_imports)]
use self::governed_write_plane::transaction_post_blob_value;
#[allow(unused_imports)]
use self::governed_write_plane::transaction_post_json_value;
#[allow(unused_imports)]
use self::governed_write_plane::validate_confirmation_evidence_post_image;
#[allow(unused_imports)]
use self::governed_write_plane::validate_evidence_effect_address_closure;
#[allow(unused_imports)]
use self::governed_write_plane::validate_evidence_lifecycle_closure;
#[allow(unused_imports)]
pub(crate) use self::governed_write_plane::validate_governed_transaction_post_image;
#[allow(unused_imports)]
use self::governed_write_plane::validate_long_term_factual_clock_post_image;
#[allow(unused_imports)]
use self::governed_write_plane::validate_long_term_version_root_post_image;
#[allow(unused_imports)]
use self::governed_write_plane::validate_long_term_version_scope_image;
#[allow(unused_imports)]
use self::governed_write_plane::validate_long_term_version_store_image;
#[allow(unused_imports)]
use self::governed_write_plane::validate_recall_index_mutation_closure;
#[allow(unused_imports)]
pub(crate) use self::governed_write_plane::validate_runtime_skill_owner_transitions;
#[allow(unused_imports)]
pub(crate) use self::governed_write_plane::GovernedTransactionPostImageLimits;
#[allow(unused_imports)]
pub(crate) use self::governed_write_plane::{
    long_term_head_transition_predecessors, long_term_source_dependency_addresses,
};
mod soul_keyed_stores;
#[allow(unused_imports)]
pub(super) use self::soul_keyed_stores::batch_json_keys;
#[allow(unused_imports)]
use self::soul_keyed_stores::batch_mutates_namespace;
#[allow(unused_imports)]
use self::soul_keyed_stores::control_mutation_value;
#[allow(unused_imports)]
use self::soul_keyed_stores::decode_optional_governed_doc;
#[allow(unused_imports)]
use self::soul_keyed_stores::decode_transaction_dependency;
#[allow(unused_imports)]
use self::soul_keyed_stores::ensure_batch_blob_address;
#[allow(unused_imports)]
use self::soul_keyed_stores::ensure_batch_json_address;
#[allow(unused_imports)]
use self::soul_keyed_stores::ensure_json_snapshot_namespace;
#[allow(unused_imports)]
use self::soul_keyed_stores::ensure_post_image_validation;
#[allow(unused_imports)]
use self::soul_keyed_stores::ensure_snapshot_blob_address;
#[allow(unused_imports)]
#[cfg(feature = "sqlite-store")]
pub(crate) use self::soul_keyed_stores::governance_policy_identity;
#[allow(unused_imports)]
use self::soul_keyed_stores::governed_image;
#[allow(unused_imports)]
use self::soul_keyed_stores::governed_long_term_material_image;
#[allow(unused_imports)]
use self::soul_keyed_stores::governed_owner_storage_addresses;
#[allow(unused_imports)]
use self::soul_keyed_stores::governed_transaction_dependency_json_reads;
#[allow(unused_imports)]
use self::soul_keyed_stores::long_term_current_material_in_state;
#[allow(unused_imports)]
pub(crate) use self::soul_keyed_stores::materialize_runtime_lifecycle_store_event;
#[allow(unused_imports)]
use self::soul_keyed_stores::memory_write_transaction_commit_error;
#[allow(unused_imports)]
use self::soul_keyed_stores::memory_write_transaction_preflight_error;
#[allow(unused_imports)]
use self::soul_keyed_stores::memory_write_transaction_preflight_error_for_authority;
#[allow(unused_imports)]
pub(crate) use self::soul_keyed_stores::snapshot_json_requires_private_export;
#[allow(unused_imports)]
pub(crate) use self::soul_keyed_stores::snapshot_key_requires_private_export;
#[allow(unused_imports)]
pub(crate) use self::soul_keyed_stores::snapshot_namespace_requires_private_export;
#[allow(unused_imports)]
use self::soul_keyed_stores::validate_batch_mutation_namespaces;
#[allow(unused_imports)]
use self::soul_keyed_stores::validate_control_audit_closure;
#[allow(unused_imports)]
pub(crate) use self::soul_keyed_stores::validate_control_document_for_scope;
#[allow(unused_imports)]
use self::soul_keyed_stores::validate_control_post_image;
#[allow(unused_imports)]
use self::soul_keyed_stores::validate_runtime_skill_owner_post_image;
#[allow(unused_imports)]
use self::soul_keyed_stores::validate_runtime_skill_scope_image;
#[allow(unused_imports)]
pub(crate) use self::soul_keyed_stores::validate_runtime_skill_store_image;
#[allow(unused_imports)]
use self::soul_keyed_stores::validate_typed_json_mutation;
pub(crate) use self::soul_keyed_stores::validate_unique_governance_policies;
#[allow(unused_imports)]
pub(crate) use self::soul_keyed_stores::RuntimeLifecycleStoreBinding;
mod catalog;
mod governance_source_count;
mod maintenance_summary;
mod message_query;
mod query_keyring;
mod replay_page;
mod task_and_closure;
mod timeline;
mod transcript_plane;
#[allow(unused_imports)]
pub(crate) use self::task_and_closure::TranscriptLifecycleOwnerPlan;
#[allow(unused_imports)]
pub(crate) use self::task_and_closure::TranscriptLifecyclePlanOptions;
#[allow(unused_imports)]
pub(crate) use self::task_and_closure::TranscriptLifecyclePlannedChange;
mod closure_validators;
#[allow(unused_imports)]
use self::closure_validators::canonical_transaction_timestamp;
#[allow(unused_imports)]
use self::closure_validators::current_unix_nanos;
#[allow(unused_imports)]
pub(crate) use self::closure_validators::current_unix_secs;
#[allow(unused_imports)]
use self::closure_validators::exact_derived_owner_subject;
#[cfg(not(target_os = "espidf"))]
#[allow(unused_imports)]
use self::closure_validators::in_memory_engine;
#[cfg(target_os = "espidf")]
#[allow(unused_imports)]
use self::closure_validators::in_memory_engine;
#[cfg(feature = "sqlite-store")]
#[allow(unused_imports)]
use self::closure_validators::sqlite_engine;
#[allow(unused_imports)]
use self::closure_validators::transcript_attr_rejection;
#[allow(unused_imports)]
use self::closure_validators::transcript_attr_repair_target_from_value;
#[allow(unused_imports)]
use self::closure_validators::transcript_attr_storage_key;
#[allow(unused_imports)]
use self::closure_validators::transcript_attr_storage_key_prefix;
#[allow(unused_imports)]
pub(crate) use self::closure_validators::transcript_derived_ref_storage_key;
#[allow(unused_imports)]
use self::closure_validators::transcript_derived_ref_storage_key_prefix;
#[allow(unused_imports)]
use self::closure_validators::transcript_owner_storage_key_prefix;
#[allow(unused_imports)]
pub(crate) use self::closure_validators::validate_conversation_recall_owner_for_scope;
#[allow(unused_imports)]
use self::closure_validators::validate_derived_ref_matches_key;
mod snapshot_and_index_ops;
use self::snapshot_and_index_ops::_dedupe_strings;
#[allow(unused_imports)]
use self::snapshot_and_index_ops::build_runtime_event;
#[allow(unused_imports)]
use self::snapshot_and_index_ops::enforce_snapshot_logical_budget;
#[allow(unused_imports)]
use self::snapshot_and_index_ops::governance_index_refs;
#[allow(unused_imports)]
use self::snapshot_and_index_ops::next_event_id;
#[cfg(not(feature = "sqlite-store"))]
#[allow(unused_imports)]
use self::snapshot_and_index_ops::sqlite_engine;
#[allow(unused_imports)]
use self::snapshot_and_index_ops::stable_hash_bytes_hex;
#[allow(unused_imports)]
use self::snapshot_and_index_ops::stable_hash_json;
#[allow(unused_imports)]
use self::snapshot_and_index_ops::triple_key;
#[allow(unused_imports)]
pub(crate) use self::snapshot_and_index_ops::validate_factual_owners;
#[allow(unused_imports)]
use self::snapshot_and_index_ops::validate_post_turn_governance_engine_open_closure;
#[allow(unused_imports)]
use self::snapshot_and_index_ops::validate_post_turn_governance_snapshot_closure;
#[allow(unused_imports)]
use self::snapshot_and_index_ops::validate_post_turn_governance_transaction_closure;
#[allow(unused_imports)]
use self::snapshot_and_index_ops::validate_procedural_feedback_engine_open_closure;
#[allow(unused_imports)]
use self::snapshot_and_index_ops::validate_raw_deleted_snapshot_closure;
#[cfg(all(feature = "sqlite-store", not(feature = "target-esp")))]
pub(crate) use self::snapshot_and_index_ops::validate_scoped_factual_archive_documents;
#[allow(unused_imports)]
pub(crate) use self::snapshot_and_index_ops::validate_scoped_projection_governed_closure;
#[allow(unused_imports)]
use self::snapshot_and_index_ops::validate_snapshot_import_contract;
#[allow(unused_imports)]
use self::snapshot_and_index_ops::validate_touched_binding_authority;
#[allow(unused_imports)]
use self::snapshot_and_index_ops::validate_touched_bound_job_authority;
#[allow(unused_imports)]
use self::snapshot_and_index_ops::validate_transcript_query_engine_open_closure;
#[allow(unused_imports)]
pub(crate) use self::snapshot_and_index_ops::validate_transcript_query_snapshot_closure;
#[allow(unused_imports)]
use self::snapshot_and_index_ops::validate_transcript_query_snapshot_closure_with_keyring;
