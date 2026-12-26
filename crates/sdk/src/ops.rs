#![cfg_attr(feature = "target-esp", allow(dead_code))]
#![allow(unused_imports)]
use bm_core::compact_runtime::CompactSortExt;

use crate::store_internal::{StoreMutationBudgetReport, STORE_SCHEMA_ID, STORE_SCHEMA_VERSION};

use bm_core::memory::IngressKind;

use bm_core::memory::{
    CanonicalTurnDelta, ConversationCatalogPage, ConversationKey, DeferredGovernanceQueueReport,
    DerivedMemoryRef, EvidenceDocumentScope, GovernedEvidenceDocumentChunk,
    GovernedEvidenceDocumentDraft, GovernedEvidenceDocumentSourceKind, GovernedMemoryOwnerRef,
    HostOpaqueRef, LongTermMemoryQuery, MemoryEvidenceAuthority, MemoryGovernancePolicyMutation,
    MemoryGovernancePolicyMutationReport as CoreMemoryGovernancePolicyMutationReport,
    MemoryHygieneInspection, MemoryHygieneOutcome, MemoryLongTermAffectedFacetDoc,
    MemoryLongTermAffectedRecord, MemoryLongTermControlDecision, MemoryLongTermControlView,
    MemoryLongTermDetailReport as CoreMemoryLongTermDetailReport,
    MemoryLongTermListReport as CoreMemoryLongTermListReport, MemoryLongTermMutation,
    MemoryLongTermMutationReport as CoreMemoryLongTermMutationReport, MemoryLongTermTarget,
    MemoryLongTermTargetResolutionReport, MemoryLongTermTombstoneRef, MemoryMutationReceipt,
    MemoryPrivacyClass, MemoryProjectionImpactReport, PostTurnGovernanceAttemptAuthorityV3,
    PostTurnGovernanceErrorClassV2, PostTurnGovernanceExecutionBlockAuthorityV1,
    PostTurnGovernanceFailureCode, PostTurnGovernanceFailureStage, PostTurnGovernanceJob,
    PostTurnPrivateGardenReport, PostTurnSemanticGovernanceReport, QueryFacetInput,
    RedactedTranscriptSlice, RelationshipDisclosureCeilingV1, RelationshipSourceControlErrorKeyV1,
    RelationshipSourceStateV1, SessionMessage, SessionTurnCommitReport, SubjectScopedRuntime,
    SubjectSoulLifecycleErrorKey, SubjectSoulReadSelectorV1, TranscriptActivityReport,
    TranscriptAttrEnvelope, TranscriptAttrWriteRejection, TranscriptCatalogLifecycle,
    TranscriptCommitReport, TranscriptEvidenceRef, TranscriptLifecycleReport,
    TranscriptLifecycleTransition, TranscriptQueryCursor, TranscriptRedactionReportItem,
    TranscriptRepairReport, TranscriptReplayView, TranscriptSearchLifecycle, TranscriptSearchPage,
    TranscriptSearchSort, TranscriptTimelineAnchor, TranscriptTimelinePage, TranscriptUtcRange,
};

use bm_core::memory::{
    CompactMemoryGraph, EvidenceBacklink, FacetCoverageSelectionReport, FacetRankFusionReport,
    GraphRecallCandidateScore, GraphRecallExpansionBudgetReport, GraphRecallRerankReport,
    MemoryGraphEdge, MemoryGraphNode, RecallDeliverySelectionDropReason,
    TemporalMemoryGraphGateReport,
};

use bm_core::skills::{
    AgentSkillDirectoryReport, AgentSkillProjectionAudit, AgentSkillRecallHit,
    AgentToolExperienceStatusReport, AgentToolHint, AgentToolProjectionAudit, AgentToolRegistryRef,
    AgentToolRegistryReport, ProjectedAgentSkillHint, RuntimeSkillDeliveryDropReason,
    RuntimeSkillOwnerLocator, RuntimeSkillOwningScope,
};

#[cfg(feature = "nonproduction-replay-harness")]
use bm_core::skills::{RuntimeSkillCreationRef, RuntimeSkillWrite};

use bm_core::{
    budget::{RuntimeBudgetReport, RuntimeRetentionQuotaReport},
    feature_gate::ProfileId,
    Error, Result,
};

use crate::{
    IntelligenceReplayInspection, MemoryCapabilityCatalog, ParsedLongTermMemoryExtraction,
    PostReplyMemoryMaintenanceOutcome, StoreSnapshot, WorkingRecallInspection,
};

use crate::{
    RuntimeLifecycleDiagnosisReport, RuntimeLifecycleModeInput, RuntimeLifecycleReport,
    RuntimeLifecycleTrigger,
};

use bm_core::memory::PromptProjectionSource;

use serde::{Deserialize, Serialize};

use serde_json::Value;

use sha2::{Digest, Sha256};

mod maintenance_and_governance_ops;
mod projection_ops;
mod recall_and_eval_ops;
mod skill_and_long_term_ops;
mod soul_and_procedural_errors;
mod unified_transcript_ops;
mod write_and_evidence_ops;
pub use self::maintenance_and_governance_ops::*;
pub(crate) use self::maintenance_and_governance_ops::{
    MemoryGovernanceBlockKind, MemoryGovernanceClaimedJobBlockReport,
    MemoryGovernanceClaimedJobBlockRequest, MemoryGovernanceClaimedJobYieldRequest,
    MemoryGovernanceJobBlockReport, MemoryGovernanceJobBlockRequest,
    MemoryGovernanceJobResumeRequest,
};
pub use self::projection_ops::*;
pub(crate) use self::projection_ops::{
    MemoryProjectionProceduralDigestContentEntry, MemoryProjectionProceduralDigestReceipt,
};
pub use self::recall_and_eval_ops::*;
pub use self::skill_and_long_term_ops::*;
pub use self::soul_and_procedural_errors::*;
pub use self::unified_transcript_ops::*;
pub use self::write_and_evidence_ops::*;

mod archive_digest;
mod governance_and_soul_ops;
mod governed_knowledge_ops;
use self::governance_and_soul_ops::archive_root_digest;
use self::governance_and_soul_ops::bounded_archive_count;
use self::governance_and_soul_ops::hash_archive_field;
use self::governance_and_soul_ops::require_canonical_archive_identity;
use self::governance_and_soul_ops::ArchiveRootCounts;
pub use self::governance_and_soul_ops::GovernedScopeArchiveEntry;
use self::governance_and_soul_ops::GovernedScopeArchiveEntryKind;
pub use self::governance_and_soul_ops::GovernedScopeArchiveRootV2;
pub use self::governance_and_soul_ops::MemoryArchiveScope;
pub use self::governance_and_soul_ops::MemoryCloseReport;
pub use self::governance_and_soul_ops::MemoryCloseRequest;
pub use self::governance_and_soul_ops::MemoryConversationListReport;
pub use self::governance_and_soul_ops::MemoryConversationListRequest;
pub use self::governance_and_soul_ops::MemoryGovernanceCredentialChangedReport;
pub use self::governance_and_soul_ops::MemoryGovernanceCredentialChangedRequest;
pub use self::governance_and_soul_ops::MemoryGovernanceJobClaimReport;
pub use self::governance_and_soul_ops::MemoryGovernanceJobClaimRequest;
pub(crate) use self::governance_and_soul_ops::MemoryGovernanceJobFailReport;
pub(crate) use self::governance_and_soul_ops::MemoryGovernanceJobFailRequest;
#[cfg(feature = "nonproduction-replay-harness")]
pub use self::governance_and_soul_ops::MemoryGovernanceJobRenewReport;
#[cfg(feature = "nonproduction-replay-harness")]
pub use self::governance_and_soul_ops::MemoryGovernanceJobRenewRequest;
#[cfg(all(test, feature = "sqlite-store"))]
pub(crate) use self::governance_and_soul_ops::MemoryGovernanceJobResumeReport;
#[cfg(feature = "nonproduction-replay-harness")]
pub use self::governance_and_soul_ops::MemoryGovernanceJobRetryReport;
pub use self::governance_and_soul_ops::MemoryGovernanceJobRetryRequest;
pub use self::governance_and_soul_ops::MemoryGovernanceJobRunReport;
pub use self::governance_and_soul_ops::MemoryGovernanceJobRunRequest;
pub use self::governance_and_soul_ops::MemoryGovernanceProviderPermissionChangedReport;
pub use self::governance_and_soul_ops::MemoryGovernanceProviderPermissionChangedRequest;
#[cfg(any(
    all(test, feature = "sqlite-store"),
    feature = "nonproduction-replay-harness"
))]
pub use self::governance_and_soul_ops::MemoryGovernanceReconcileReport;
#[cfg(any(
    all(test, feature = "sqlite-store"),
    feature = "nonproduction-replay-harness"
))]
pub use self::governance_and_soul_ops::MemoryGovernanceReconcileRequest;
pub use self::governance_and_soul_ops::MemoryInspectionReport;
pub use self::governance_and_soul_ops::MemoryInspectionRequest;
pub use self::governance_and_soul_ops::MemoryRecoverReport;
pub use self::governance_and_soul_ops::MemoryRecoverRequest;
pub use self::governance_and_soul_ops::MemoryReplayReport;
pub use self::governance_and_soul_ops::MemoryReplayRequest;
pub use self::governance_and_soul_ops::MemoryRetentionCompactionReport;
pub use self::governance_and_soul_ops::MemoryRetentionCompactionRequest;
pub use self::governance_and_soul_ops::MemorySpaceArchive;
pub use self::governance_and_soul_ops::MemorySpaceExportReport;
pub use self::governance_and_soul_ops::MemorySpaceExportRequest;
pub use self::governance_and_soul_ops::MemorySpaceImportConflict;
pub use self::governance_and_soul_ops::MemorySpaceImportReport;
pub use self::governance_and_soul_ops::MemorySpaceImportRequest;
pub use self::governance_and_soul_ops::MemorySpacePrivateMaterialPolicy;
pub use self::governance_and_soul_ops::MemorySpaceProjectionScope;
pub(crate) use self::governance_and_soul_ops::MemorySpaceScope;
pub use self::governance_and_soul_ops::MemoryTranscriptActivityReport;
pub use self::governance_and_soul_ops::MemoryTranscriptActivityRequest;
pub use self::governance_and_soul_ops::MemoryTranscriptAttrWriteReport;
pub use self::governance_and_soul_ops::MemoryTranscriptAttrWriteRequest;
pub use self::governance_and_soul_ops::MemoryTranscriptCommitReport;
pub use self::governance_and_soul_ops::MemoryTranscriptCommitRequest;
pub use self::governance_and_soul_ops::MemoryTranscriptExportReport;
pub use self::governance_and_soul_ops::MemoryTranscriptExportRequest;
pub use self::governance_and_soul_ops::MemoryTranscriptLifecycleReport;
pub use self::governance_and_soul_ops::MemoryTranscriptLifecycleRequest;
pub use self::governance_and_soul_ops::MemoryTranscriptRepairReport;
pub use self::governance_and_soul_ops::MemoryTranscriptRepairRequest;
pub use self::governance_and_soul_ops::MemoryTranscriptReplayReport;
pub use self::governance_and_soul_ops::MemoryTranscriptReplayRequest;
pub use self::governance_and_soul_ops::MemoryTranscriptSearchReport;
pub use self::governance_and_soul_ops::MemoryTranscriptSearchRequest;
pub use self::governance_and_soul_ops::MemoryTranscriptSearchScope;
pub use self::governance_and_soul_ops::MemoryTranscriptTimelineReport;
pub use self::governance_and_soul_ops::MemoryTranscriptTimelineRequest;
pub use self::governance_and_soul_ops::RuntimeOperatorAction;
pub use self::governance_and_soul_ops::RuntimeOperatorActionReport;
use self::governance_and_soul_ops::GOVERNED_SCOPE_ARCHIVE_ROOT_DIGEST_DOMAIN;
pub use self::governance_and_soul_ops::GOVERNED_SCOPE_ARCHIVE_ROOT_SCHEMA_VERSION;
pub use self::governed_knowledge_ops::{
    MemoryEvidenceDependentReconcileReport, MemoryEvidenceDependentReconcileRequest,
    MemoryEvidenceDocumentListReport, MemoryEvidenceDocumentListRequest,
    MemoryEvidenceDocumentSummary, MemoryLogicalEvidenceDocumentReplaceReport,
    MemoryLogicalEvidenceDocumentReplaceRequest,
};
