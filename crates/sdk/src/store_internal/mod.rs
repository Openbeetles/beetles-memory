//! SDK-private store backends for Beetle Memory.
//!
//! This module owns the SDK persistence implementations, schema manifests,
//! event log contract, snapshots, and repair reports. Integrators configure a
//! backend and capacity profile; they do not define Beetle Memory persistence
//! semantics.

#![allow(unused_imports)]
pub(crate) mod config;
pub(crate) mod embedded_vfs;
#[cfg(not(feature = "target-esp"))]
pub(crate) mod embedded_wal;
pub(crate) mod error;
pub(crate) mod event;
pub(crate) mod manifest;
pub(crate) mod mutation;
pub(crate) mod procedural_selection;
pub(crate) mod snapshot;
pub(crate) mod storage_io;
#[cfg(not(feature = "target-esp"))]
pub(crate) mod wal_log;

#[cfg(not(feature = "target-esp"))]
pub(crate) mod agent_tool_experience;
#[cfg(not(feature = "target-esp"))]
mod embedded;
#[cfg(not(feature = "target-esp"))]
mod embedded_flash;
#[cfg(not(feature = "target-esp"))]
mod engine;
#[cfg(all(
    test,
    not(feature = "target-esp"),
    feature = "nonproduction-replay-harness"
))]
pub(crate) use engine::StoreScopedVisualMediaProjection;
#[cfg(not(feature = "target-esp"))]
pub(crate) use engine::{
    classify_event_disclosure, event_is_protected_owner, json_document_is_protected_owner,
};
#[cfg(not(feature = "target-esp"))]
pub(crate) use perception::scoped_visual_media_owners;
#[cfg(all(not(feature = "target-esp"), not(target_os = "espidf")))]
mod in_memory;
#[cfg(not(feature = "target-esp"))]
mod message_index;
#[cfg(not(feature = "target-esp"))]
pub(crate) mod perception;
#[cfg(not(feature = "target-esp"))]
mod platform;
#[cfg(not(feature = "target-esp"))]
pub(crate) use platform::StoredContinuityCapsule;
#[cfg(not(feature = "target-esp"))]
pub(crate) mod post_turn_governance;
#[cfg(not(feature = "target-esp"))]
pub(crate) mod procedural_feedback;
#[cfg(not(feature = "target-esp"))]
pub(crate) mod recall_index;
#[cfg(not(feature = "target-esp"))]
pub(crate) mod recall_read;
#[cfg(not(feature = "target-esp"))]
pub(crate) mod schema;
#[cfg(not(feature = "target-esp"))]
pub(crate) mod scoped_projection_plan;
#[cfg(all(not(feature = "target-esp"), feature = "sqlite-store"))]
mod sqlite;
#[cfg(all(not(feature = "target-esp"), feature = "sqlite-store"))]
pub use sqlite::compact::SqliteCompactionReport;
#[cfg(feature = "sqlite-store")]
mod sqlite_capacity_sample;
#[cfg(not(feature = "target-esp"))]
pub(crate) mod subject_soul;
#[cfg(not(feature = "target-esp"))]
mod transaction;
#[cfg(not(feature = "target-esp"))]
pub(crate) mod unified_transcript;
#[cfg(not(feature = "target-esp"))]
pub(crate) mod unified_transcript_cas;
#[cfg(not(feature = "target-esp"))]
pub(crate) use transaction::serialized_len;
#[cfg(all(feature = "sqlite-store", not(feature = "target-esp")))]
pub(crate) mod archive_volume;
#[cfg(all(not(feature = "target-esp"), feature = "sqlite-store"))]
pub(crate) use transaction::event_matches_scoped_projection;
pub(crate) mod transcript_cursor;
#[cfg(not(feature = "target-esp"))]
mod transcript_query;
#[cfg(not(feature = "target-esp"))]
pub(crate) use transcript_query::catalog_head_key;
#[cfg(all(
    test,
    feature = "nonproduction-replay-harness",
    not(feature = "target-esp")
))]
pub(crate) use transcript_query::{
    catalog_state_key, TRANSCRIPT_CATALOG_HEAD_NAMESPACE, TRANSCRIPT_CATALOG_STATE_NAMESPACE,
};
#[cfg(not(feature = "target-esp"))]
pub(crate) mod transcript_window;

pub(crate) use config::{enforce_event_key_budget, enforce_logical_key_budget, store_budget_error};
pub use config::{
    profile_memory_system_kind, StoreBackendConfig, StoreBackendKind, StoreCapacityBudget,
    StorePathBudget,
};
pub use error::{
    SqliteOpenObservation, SqliteRepairOutcome, SqliteVerificationFinding,
    SqliteVerificationReport, StoreMountMode, StoreOpenReport, StoreRepairReport,
};
pub use event::{
    MemoryStoreEvent, MemoryStoreEventKind, StoreEventLog, StoreEventScope,
    StorePhysicalOwningScope,
};
pub(crate) use manifest::{materialize_metric_event_source, StoreMetricEventSourceRead};
pub use manifest::{
    StoreProjectionScope, StoreSchemaManifest, STORE_SCHEMA_ID, STORE_SCHEMA_VERSION,
};
pub use mutation::{
    StoreBlobPrecondition, StoreJsonPrecondition, StoreMutation, StoreMutationBatch,
    StoreMutationBatchReport, StoreMutationBudgetReport,
};
#[cfg(any(test, feature = "nonproduction-replay-harness"))]
pub use snapshot::StoreSnapshotBlob;
#[cfg(all(feature = "sqlite-store", not(feature = "target-esp")))]
pub(crate) use snapshot::{ArchiveDataRow, ArchiveDocumentPolicy};
pub use snapshot::{StoreSnapshot, StoreSnapshotJsonDoc};
#[cfg(feature = "nonproduction-replay-harness")]
pub use snapshot::{StoreSnapshotExportReport, StoreSnapshotImportReport};
pub use storage_io::{DefaultVfsStorageIo, EmbeddedFileWriteCost, EmbeddedStorageIo};

#[cfg(feature = "target-esp")]
pub use crate::runtime::esp_compact::store::CompactEspStore as StorePlatform;

#[cfg(all(not(feature = "target-esp"), feature = "nonproduction-replay-harness"))]
pub use agent_tool_experience::{
    AgentToolExperienceStoreLimitsV1, AgentToolExperienceStoreMutationOutcomeV1,
    AgentToolExperienceStoreMutationPlanV1,
};
#[cfg(all(not(feature = "target-esp"), feature = "nonproduction-replay-harness"))]
pub use embedded::EmbeddedStoreEngine;
#[cfg(all(not(feature = "target-esp"), feature = "nonproduction-replay-harness"))]
pub use engine::StoreSnapshotReplaceReport;
#[cfg(not(feature = "target-esp"))]
pub use engine::{
    StoreEngine, StoreScopedProjection, StoreScopedProjectionReplaceReport,
    StoreScopedProjectionReplaceRequest, StoreScopedProjectionRequest, StoreScopedProjectionScope,
};
#[cfg(all(not(feature = "target-esp"), not(target_os = "espidf")))]
pub use in_memory::InMemoryStoreEngine;
#[cfg(not(feature = "target-esp"))]
pub(crate) use platform::compaction;
#[cfg(all(not(feature = "target-esp"), feature = "nonproduction-replay-harness"))]
pub(crate) use platform::StorePlatformPreparation;
#[cfg(not(feature = "target-esp"))]
#[allow(unused_imports)]
pub(crate) use platform::TranscriptLifecyclePlanOptions;
#[cfg(not(feature = "target-esp"))]
pub(crate) use platform::{
    canonical_subject_soul_full_intent_digest, materialize_runtime_lifecycle_store_event,
    snapshot_json_requires_private_export, snapshot_key_requires_private_export,
    snapshot_namespace_requires_private_export, transcript_derived_ref_storage_key,
    validate_scoped_projection_governed_closure, RuntimeLifecycleStoreBinding,
    StoreMutationOperationOutcome, StoreMutationOperationPlan, StoreMutationOperationPreflight,
    StoreOwnerMutationPlan, GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE,
    GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE,
};
#[cfg(not(feature = "target-esp"))]
pub use platform::{
    StorePlatform, V32AppendTurnItemsReport, V32BeginTurnReport, V32DeleteRawReport,
    V32FinishTurnReport, V32TransitionLifecycleReport,
};
#[cfg(not(feature = "target-esp"))]
pub(crate) use schema::{
    governed_evidence_source_claim_manifest_key,
    validate_governed_evidence_source_claim_scope_closure, GovernedEvidenceOwnerClaimBinding,
    GovernedEvidenceSourceClaimManifest, GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE,
    LONG_TERM_HEAD_MANIFEST_NAMESPACE, LONG_TERM_VERSION_MATERIAL_NAMESPACE,
    LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE, RUNTIME_SKILL_RECORD_NAMESPACE,
    RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
};
#[cfg(all(
    not(feature = "target-esp"),
    feature = "sqlite-store",
    feature = "nonproduction-replay-harness"
))]
pub use sqlite::SqliteStoreEngine;
#[cfg(not(feature = "target-esp"))]
pub(crate) use transaction::merge_json_preconditions;
#[cfg(not(feature = "target-esp"))]
pub(crate) use transaction::StoreReadReceipt;
#[cfg(not(feature = "target-esp"))]
pub(crate) use transaction::{
    scoped_projection_json_addresses, GraphRepairAuthority, StoreGovernedEvidenceExactReadRequest,
    StoreGovernedEvidenceExactReadResult, StoreTransactionAdmission,
};
#[cfg(all(
    test,
    not(feature = "target-esp"),
    feature = "nonproduction-replay-harness"
))]
pub(crate) use transaction::{
    StoreAdmissionAuthority, StoreBoundedKnownBlobRead, StoreBoundedKnownJsonRead,
    StoreBoundedKnownKeyReadResult, StoreImmutableReadSession, StoreReadSessionState,
};
#[cfg(all(not(feature = "target-esp"), feature = "nonproduction-replay-harness"))]
pub use transaction::{
    StoreBlobAddress, StoreConsistentBlobRead, StoreConsistentJsonRead, StoreConsistentReadRequest,
    StoreConsistentReadResult, StoreJsonAddress,
};
#[cfg(not(feature = "target-esp"))]
pub use transaction::{StoreEngineMutation, StoreTransactionReport, StoreTransactionRequest};
