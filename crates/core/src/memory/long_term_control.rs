#[allow(unused_imports)]
use crate::compact_runtime::CompactBTreeExt;
#[allow(unused_imports)]
use crate::compact_runtime::CompactSortExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{hash_map::DefaultHasher, BTreeMap, BTreeSet};
use std::hash::{Hash, Hasher};
use std::sync::Mutex;

use crate::error::{Error, Result};

use super::governed_post_image::{
    revision_is_exact_successor, GovernedDocumentImage, GovernedPostImageValidation,
};
use super::long_term::scoped_long_term_control_storage_key;
use super::long_term_version::{
    LongTermMemoryCorrectionEvidence, LongTermMemoryCorrectionLifecycle,
    LongTermMemoryHeadManifest, LongTermMemoryHumanConfirmationEvidence,
    LongTermMemoryVersionMaterialImage, LongTermVersionRetentionLease,
};
use super::{
    long_term_memory_evidence_summary, plan_long_term_memory_owner_mutation,
    plan_long_term_memory_upsert, DerivedMemoryPlane, DerivedMemoryRef, FacetReportView,
    GovernedContractFailure, GovernedContractValidation, GovernedMemoryOwnerPlane,
    GovernedMemoryOwnerRef, GovernedOwnerRevisionRef, GovernedOwnerTermination,
    GovernedOwnerTransition, LongTermMemoryDraft, LongTermMemoryEntry, LongTermMemoryEntryPlan,
    LongTermMemoryKind, LongTermMemoryOwnerMutation, LongTermMemoryQuery, LongTermMemoryReadStore,
    LongTermMemorySlot, LongTermMemorySourceScope, LongTermMemoryStaleHint, LongTermMemoryStore,
    LongTermMemoryVersionMaterial, MemoryPrivacyClass, MemorySpaceId,
    MemorySubjectVisibilityPolicy, SubjectId, SubjectKind, SubjectLifecycleState, SubjectRegistry,
    TranscriptEvidenceRef,
};

mod tombstone_scope;
pub use tombstone_scope::LongTermTombstoneScope;

fn plan_or_apply_owner_mutation(
    store: &dyn LongTermMemoryStore,
    previous: &LongTermMemoryEntry,
    mutation: &LongTermMemoryOwnerMutation,
    now_secs: u64,
    dry_run: bool,
) -> Result<LongTermMemoryEntryPlan> {
    if dry_run {
        Ok(plan_long_term_memory_owner_mutation(
            previous, mutation, now_secs,
        ))
    } else {
        store.mutate_owner(&previous.id, mutation, now_secs)
    }
}

pub const LONG_TERM_CONTROL_REVISION_NAMESPACE: &str = "long_term_control_revision";
pub const LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE: &str = "long_term_control_tombstone";
pub const LONG_TERM_GOVERNANCE_POLICY_NAMESPACE: &str = "long_term_governance_policy";
pub const LONG_TERM_CONTROL_AUDIT_NAMESPACE: &str = "long_term_control_audit";
pub const LONG_TERM_CONTROL_SCHEMA_VERSION: u32 = 5;
pub const LONG_TERM_CONTROL_TOMBSTONE_SCHEMA_VERSION: u32 = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Hash)]
#[serde(rename_all = "snake_case")]
pub enum LongTermControlOperation {
    Refresh,
    Correct,
    Supersede,
    Invalidate,
    Delete,
    ForgetByQuery,
    MarkStale,
    ChangeScope,
    ChangePrivacy,
    PolicySuppress,
    PolicyPause,
    PolicyResume,
    PolicyRemoveSuppression,
}

impl LongTermControlOperation {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Refresh => "refresh",
            Self::Correct => "correct",
            Self::Supersede => "supersede",
            Self::Invalidate => "invalidate",
            Self::Delete => "delete",
            Self::ForgetByQuery => "forget_by_query",
            Self::MarkStale => "mark_stale",
            Self::ChangeScope => "change_scope",
            Self::ChangePrivacy => "change_privacy",
            Self::PolicySuppress => "policy.suppress",
            Self::PolicyPause => "policy.pause",
            Self::PolicyResume => "policy.resume",
            Self::PolicyRemoveSuppression => "policy.remove_suppression",
        }
    }

    pub fn from_label(value: &str) -> Option<Self> {
        match value.trim() {
            "refresh" => Some(Self::Refresh),
            "correct" => Some(Self::Correct),
            "supersede" => Some(Self::Supersede),
            "invalidate" => Some(Self::Invalidate),
            "delete" => Some(Self::Delete),
            "forget_by_query" => Some(Self::ForgetByQuery),
            "mark_stale" => Some(Self::MarkStale),
            "change_scope" => Some(Self::ChangeScope),
            "change_privacy" => Some(Self::ChangePrivacy),
            "policy.suppress" => Some(Self::PolicySuppress),
            "policy.pause" => Some(Self::PolicyPause),
            "policy.resume" => Some(Self::PolicyResume),
            "policy.remove_suppression" => Some(Self::PolicyRemoveSuppression),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Hash)]
#[serde(rename_all = "snake_case")]
pub enum LongTermInvalidationReasonCode {
    FactuallyIncorrect,
    SourceAuthorityRevoked,
    ContradictedByGovernedEvidence,
    IntegrityViolation,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LongTermInvalidationContract {
    pub target: MemoryLongTermTarget,
    pub reason_code: LongTermInvalidationReasonCode,
    pub governed_evidence_refs: Vec<GovernedOwnerRevisionRef>,
    pub actor_subject_id: SubjectId,
    pub audit_reason: String,
}

impl LongTermInvalidationContract {
    pub fn validate_contract(&self) -> GovernedContractValidation {
        let mut failures = Vec::new();
        if self.actor_subject_id.trim().is_empty()
            || self.actor_subject_id != self.actor_subject_id.trim()
        {
            failures.push(GovernedContractFailure::InvalidationActorMissing);
        }
        if self.audit_reason.trim().is_empty() || self.audit_reason != self.audit_reason.trim() {
            failures.push(GovernedContractFailure::InvalidationAuditReasonMissing);
        }
        if self.governed_evidence_refs.is_empty() {
            failures.push(GovernedContractFailure::InvalidationEvidenceMissing);
        }
        if self.governed_evidence_refs.iter().any(|evidence| {
            !evidence.is_valid()
                || evidence.owner_ref.owner_plane != GovernedMemoryOwnerPlane::EvidenceDocument
        }) {
            failures.push(GovernedContractFailure::InvalidationEvidenceOwnerInvalid);
        }
        failures.compact_sort();
        failures.dedup();
        GovernedContractValidation {
            accepted: failures.is_empty(),
            failures,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Hash)]
#[serde(rename_all = "snake_case")]
pub enum MemoryLongTermControlView {
    HostUi,
    Operator,
    RawOwner,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryLongTermSelector {
    pub query: LongTermMemoryQuery,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence_ref: Option<TranscriptEvidenceRef>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryLongTermTarget {
    RecordId(String),
    Slot(LongTermMemorySlot),
    TranscriptDerivedRef(DerivedMemoryRef),
    Query(MemoryLongTermSelector),
}

impl MemoryLongTermTarget {
    pub fn exact_record_id(&self) -> Option<String> {
        match self {
            Self::RecordId(id) => Some(id.clone()),
            Self::Slot(slot) => slot.stable_id(),
            Self::TranscriptDerivedRef(reference)
                if matches!(
                    reference.plane,
                    DerivedMemoryPlane::LongTerm | DerivedMemoryPlane::SharedFact
                ) =>
            {
                Some(long_term_record_id_from_derived_ref(reference))
            }
            Self::TranscriptDerivedRef(_) | Self::Query(_) => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryLongTermMutation {
    Correct {
        target: MemoryLongTermTarget,
        replacement: LongTermMemoryDraft,
    },
    Supersede {
        target: MemoryLongTermTarget,
        replacement: LongTermMemoryDraft,
    },
    Invalidate {
        contract: LongTermInvalidationContract,
    },
    Delete {
        target: MemoryLongTermTarget,
    },
    ForgetByQuery {
        selector: MemoryLongTermSelector,
        confirmation_token: Option<String>,
    },
    MarkStale {
        target: MemoryLongTermTarget,
        stale_hint: LongTermMemoryStaleHint,
    },
    ChangeScope {
        target: MemoryLongTermTarget,
        source_scope: LongTermMemorySourceScope,
        subject_visibility: MemorySubjectVisibilityPolicy,
    },
    ChangePrivacy {
        target: MemoryLongTermTarget,
        privacy: MemoryPrivacyClass,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Hash)]
pub struct MemoryGovernanceSelector {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_space_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject_id: Option<SubjectId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<LongTermMemoryKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topic_pattern: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_chat_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_scope: Option<LongTermMemorySourceScope>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Hash)]
#[serde(rename_all = "snake_case")]
pub enum MemoryGovernanceSuppressionDuration {
    UntilManualResume,
    UntilUnixSecs(u64),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryGovernancePolicyMutation {
    Pause {
        selector: MemoryGovernanceSelector,
        expires_at: Option<u64>,
    },
    Resume {
        target: MemoryGovernancePolicyRef,
    },
    Suppress {
        selector: MemoryGovernanceSelector,
        duration: MemoryGovernanceSuppressionDuration,
    },
    RemoveSuppression {
        target: MemoryGovernancePolicyRef,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryGovernancePolicyRef {
    pub policy_id: String,
    pub policy_revision: u64,
}

impl MemoryGovernancePolicyMutation {
    pub fn control_operation(&self) -> LongTermControlOperation {
        match self {
            Self::Pause { .. } => LongTermControlOperation::PolicyPause,
            Self::Resume { .. } => LongTermControlOperation::PolicyResume,
            Self::Suppress { .. } => LongTermControlOperation::PolicySuppress,
            Self::RemoveSuppression { .. } => LongTermControlOperation::PolicyRemoveSuppression,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LongTermMemoryControlListRequest {
    pub query: LongTermMemoryQuery,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    pub limit: usize,
    pub view: MemoryLongTermControlView,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LongTermMemoryControlDetailRequest {
    pub target: MemoryLongTermTarget,
    pub view: MemoryLongTermControlView,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LongTermMemoryControlMutationRequest {
    pub operation: MemoryLongTermMutation,
    pub reason: String,
    pub dry_run: bool,
    pub factual_owner_id: MemorySpaceId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor_subject_id: Option<SubjectId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_space_id: Option<String>,
    pub now_secs: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryLongTermRecordReport {
    pub record: LongTermMemoryEntry,
    pub evidence_summary: String,
    pub transcript_refs: Vec<TranscriptEvidenceRef>,
    pub tombstoned: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryLongTermListReport {
    pub records: Vec<MemoryLongTermRecordReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    pub total_visible: usize,
    pub view: MemoryLongTermControlView,
}

/// A compact, query-specific catalog row. Inspection may release the full
/// governed owner projection after constructing this row.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct LongTermControlCatalogRow {
    pub id: String,
    exactness_priority: u8,
    confidence_rank: u8,
    observed_at: u64,
    updated_at: u64,
    created_at: u64,
    record_digest: String,
}

impl LongTermControlCatalogRow {
    pub fn from_entry(
        entry: &LongTermMemoryEntry,
        query: &LongTermMemoryQuery,
        now_secs: u64,
    ) -> Result<Option<Self>> {
        let query = query.normalized();
        if !super::long_term::long_term_memory_matches_query(entry, &query, now_secs) {
            return Ok(None);
        }
        Self::from_matching_entry(entry, &query).map(Some)
    }

    fn from_matching_entry(
        entry: &LongTermMemoryEntry,
        query: &LongTermMemoryQuery,
    ) -> Result<Self> {
        let bytes = crate::compact_runtime::json::to_vec(entry)
            .map_err(|error| Error::config("long_term_control_cursor", error.to_string()))?;
        Ok(Self {
            id: entry.id.clone(),
            exactness_priority: super::long_term::query_exactness_priority(entry, query),
            confidence_rank: super::long_term::confidence_rank(entry.confidence),
            observed_at: super::long_term::entry_observed_at(entry),
            updated_at: entry.updated_at,
            created_at: entry.created_at,
            record_digest: format!("{:x}", Sha256::digest(bytes)),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LongTermControlPagePlan {
    pub record_ids: Vec<String>,
    pub next_cursor: Option<String>,
    pub total_visible: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryLongTermDetailReport {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub record: Option<LongTermMemoryEntry>,
    pub revisions: Vec<LongTermMemoryControlRevision>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tombstone: Option<LongTermMemoryTombstone>,
    pub transcript_refs: Vec<TranscriptEvidenceRef>,
    pub view: MemoryLongTermControlView,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryLongTermTargetResolutionReport {
    pub resolved_count: usize,
    pub ambiguous_count: usize,
    pub not_found_count: usize,
    pub resolved_record_ids: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryLongTermAffectedRecord {
    pub record_id: String,
    pub operation: String,
    pub previous_owner_revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_owner_revision: Option<u64>,
    pub previous_source_revision: Option<u64>,
    pub new_source_revision: Option<u64>,
    pub previous_digest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_digest: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryLongTermTombstoneRef {
    pub record_id: String,
    pub tombstone_id: String,
    pub operation: LongTermControlOperation,
    pub last_owner_revision: u64,
    pub last_source_revision: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryLongTermControlDecision {
    pub accepted: bool,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmation_token: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryProjectionImpactReport {
    pub affected_record_ids: Vec<String>,
    /// Present only when all affected owners have the same audience.
    pub subject_visibility: Option<MemorySubjectVisibilityPolicy>,
    pub recall_projection_must_refresh: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

impl Default for MemoryProjectionImpactReport {
    fn default() -> Self {
        Self {
            affected_record_ids: Vec::new(),
            subject_visibility: None,
            recall_projection_must_refresh: false,
            notes: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryDeferredGovernanceImpactReport {
    pub policy_ids: Vec<String>,
    pub deferred_jobs_may_be_affected: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryLongTermAffectedFacetDoc {
    pub action: String,
    pub owner_token: String,
    pub report_view: FacetReportView,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryLongTermMutationReport {
    pub accepted: bool,
    pub dry_run: bool,
    pub operation: &'static str,
    pub target_report: MemoryLongTermTargetResolutionReport,
    pub affected_records: Vec<MemoryLongTermAffectedRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub affected_facet_docs: Vec<MemoryLongTermAffectedFacetDoc>,
    pub tombstones: Vec<MemoryLongTermTombstoneRef>,
    pub evidence_refs: Vec<DerivedMemoryRef>,
    pub transcript_refs: Vec<TranscriptEvidenceRef>,
    pub policy_decision: MemoryLongTermControlDecision,
    pub projection_impact: MemoryProjectionImpactReport,
    pub deferred_governance_impact: MemoryDeferredGovernanceImpactReport,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audit_event_id: Option<String>,
    pub reason: String,
}

/// The authority for this transition, distinct from retained historical provenance.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum LongTermTransitionBasis {
    ExplicitControl,
    SourceGoverned {
        authoritative_sources: Vec<super::TranscriptEvidenceRef>,
    },
}

impl LongTermTransitionBasis {
    pub fn validate(&self, space: &str, operation: LongTermControlOperation) -> Result<()> {
        if matches!(self, Self::ExplicitControl) && operation == LongTermControlOperation::Refresh {
            return Err(Error::config(
                "long_term_transition_basis",
                "ordinary refresh cannot claim explicit control",
            ));
        }
        if let Self::SourceGoverned {
            authoritative_sources,
        } = self
        {
            if !matches!(
                operation,
                LongTermControlOperation::Refresh | LongTermControlOperation::Delete
            ) || authoritative_sources.iter().any(|source| {
                source.memory_space_id != space
                    || source
                        .subject_id
                        .as_deref()
                        .is_none_or(|id| id.is_empty() || id.trim() != id)
                    || super::TranscriptEvidenceRef::parse_display_citation(
                        &source.display_citation(),
                    )
                    .is_none()
            }) || authoritative_sources
                .windows(2)
                .any(|pair| pair[0].display_citation() >= pair[1].display_citation())
            {
                return Err(Error::config(
                    "long_term_transition_basis",
                    "noncanonical factual transition authority",
                ));
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LongTermMemoryControlRevisionIntent {
    pub revision_id: String,
    pub memory_space_id: String,
    pub factual_owner_id: MemorySpaceId,
    pub operation: LongTermControlOperation,
    pub basis: LongTermTransitionBasis,
    pub invalidation_reason_code: Option<LongTermInvalidationReasonCode>,
    pub transition: GovernedOwnerTransition,
    pub governed_evidence_refs: Vec<GovernedOwnerRevisionRef>,
    pub actor_subject_id: Option<SubjectId>,
    pub reason: String,
    pub created_at: u64,
}

impl LongTermMemoryControlRevisionIntent {
    #[allow(clippy::too_many_arguments)]
    pub fn for_owner_change(
        revision_id: impl Into<String>,
        operation: LongTermControlOperation,
        before: &LongTermMemoryEntry,
        after: Option<&LongTermMemoryEntry>,
        reason: impl Into<String>,
        factual_owner_id: MemorySpaceId,
        actor_subject_id: Option<SubjectId>,
        memory_space_id: impl Into<String>,
        created_at: u64,
        governed_evidence_refs: Vec<GovernedOwnerRevisionRef>,
    ) -> Result<Self> {
        Self::for_owner_change_with_invalidation_reason(
            revision_id,
            operation,
            before,
            after,
            reason,
            factual_owner_id,
            actor_subject_id,
            memory_space_id,
            created_at,
            governed_evidence_refs,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn for_invalidation(
        revision_id: impl Into<String>,
        before: &LongTermMemoryEntry,
        reason_code: LongTermInvalidationReasonCode,
        reason: impl Into<String>,
        factual_owner_id: MemorySpaceId,
        actor_subject_id: SubjectId,
        memory_space_id: impl Into<String>,
        created_at: u64,
        governed_evidence_refs: Vec<GovernedOwnerRevisionRef>,
    ) -> Result<Self> {
        Self::for_owner_change_with_invalidation_reason(
            revision_id,
            LongTermControlOperation::Invalidate,
            before,
            None,
            reason,
            factual_owner_id,
            Some(actor_subject_id),
            memory_space_id,
            created_at,
            governed_evidence_refs,
            Some(reason_code),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn for_owner_change_with_invalidation_reason(
        revision_id: impl Into<String>,
        operation: LongTermControlOperation,
        before: &LongTermMemoryEntry,
        after: Option<&LongTermMemoryEntry>,
        reason: impl Into<String>,
        factual_owner_id: MemorySpaceId,
        actor_subject_id: Option<SubjectId>,
        memory_space_id: impl Into<String>,
        created_at: u64,
        governed_evidence_refs: Vec<GovernedOwnerRevisionRef>,
        invalidation_reason_code: Option<LongTermInvalidationReasonCode>,
    ) -> Result<Self> {
        let termination = match operation {
            LongTermControlOperation::Refresh => GovernedOwnerTermination::Revised,
            LongTermControlOperation::Correct => GovernedOwnerTermination::Corrected,
            LongTermControlOperation::Supersede => GovernedOwnerTermination::Superseded,
            LongTermControlOperation::Invalidate => GovernedOwnerTermination::Invalidated,
            LongTermControlOperation::Delete => GovernedOwnerTermination::Deleted,
            LongTermControlOperation::ForgetByQuery => GovernedOwnerTermination::Forgotten,
            LongTermControlOperation::MarkStale
            | LongTermControlOperation::ChangeScope
            | LongTermControlOperation::ChangePrivacy => GovernedOwnerTermination::Revised,
            LongTermControlOperation::PolicySuppress
            | LongTermControlOperation::PolicyPause
            | LongTermControlOperation::PolicyResume
            | LongTermControlOperation::PolicyRemoveSuppression => {
                return Err(Error::config(
                    "long_term_control_revision_intent",
                    "policy operations do not create owner version transitions",
                ));
            }
        };
        let predecessor = GovernedOwnerRevisionRef::try_new(
            GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, before.id.clone()),
            before.owner_revision,
        )?;
        let successor = after
            .map(|entry| {
                GovernedOwnerRevisionRef::try_new(
                    GovernedMemoryOwnerRef::new(
                        GovernedMemoryOwnerPlane::LongTerm,
                        entry.id.clone(),
                    ),
                    entry.owner_revision,
                )
            })
            .transpose()?;
        let mut governed_evidence_refs = governed_evidence_refs;
        governed_evidence_refs.compact_sort();
        governed_evidence_refs.dedup();
        let intent = Self {
            revision_id: revision_id.into(),
            memory_space_id: memory_space_id.into(),
            factual_owner_id,
            operation,
            basis: if operation == LongTermControlOperation::Refresh {
                LongTermTransitionBasis::SourceGoverned {
                    authoritative_sources: Vec::new(),
                }
            } else {
                LongTermTransitionBasis::ExplicitControl
            },
            invalidation_reason_code,
            transition: GovernedOwnerTransition {
                predecessor,
                terminated_at: created_at,
                termination,
                successor,
            },
            governed_evidence_refs,
            actor_subject_id,
            reason: reason.into(),
            created_at,
        };
        intent.validate_contract()?;
        Ok(intent)
    }

    pub fn validate_contract(&self) -> Result<()> {
        self.basis.validate(&self.memory_space_id, self.operation)?;
        if self.revision_id.trim().is_empty()
            || self.revision_id != self.revision_id.trim()
            || self.memory_space_id.trim().is_empty()
            || self.memory_space_id != self.memory_space_id.trim()
            || self.factual_owner_id.trim().is_empty()
            || self.factual_owner_id != self.factual_owner_id.trim()
            || self.factual_owner_id != self.memory_space_id
            || self.reason.trim().is_empty()
            || self.reason != self.reason.trim()
            || self.created_at == 0
            || self.transition.terminated_at < self.created_at
            || (self.operation == LongTermControlOperation::Invalidate)
                != self.invalidation_reason_code.is_some()
            || self
                .governed_evidence_refs
                .windows(2)
                .any(|pair| pair[0] >= pair[1])
            || self.governed_evidence_refs.iter().any(|evidence| {
                !evidence.is_valid()
                    || evidence.owner_ref.owner_plane != GovernedMemoryOwnerPlane::EvidenceDocument
            })
        {
            return Err(Error::config(
                "long_term_control_revision_intent",
                "revision intent identity, scope, transition, evidence, reason, or time is invalid",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LongTermMemoryControlRevision {
    pub schema_version: u32,
    pub revision_id: String,
    pub memory_space_id: String,
    pub factual_owner_id: MemorySpaceId,
    pub operation: LongTermControlOperation,
    pub basis: LongTermTransitionBasis,
    pub invalidation_reason_code: Option<LongTermInvalidationReasonCode>,
    pub transition: GovernedOwnerTransition,
    pub predecessor_material_digest: String,
    pub successor_material_digest: Option<String>,
    pub governed_evidence_refs: Vec<GovernedOwnerRevisionRef>,
    pub reason: String,
    pub actor_subject_id: Option<SubjectId>,
    pub created_at: u64,
    pub content_digest: String,
}

impl LongTermMemoryControlRevision {
    pub fn bind(
        mut intent: LongTermMemoryControlRevisionIntent,
        predecessor: &LongTermMemoryVersionMaterial,
        successor: Option<&LongTermMemoryVersionMaterial>,
    ) -> Result<Self> {
        intent.validate_contract()?;
        let monotonic_successor_time =
            predecessor
                .origin
                .valid_from
                .checked_add(1)
                .ok_or_else(|| {
                    Error::config(
                        "long_term_control_revision",
                        "predecessor validity time cannot advance without overflow",
                    )
                })?;
        intent.transition.terminated_at = intent.created_at.max(monotonic_successor_time);
        let transition_validation = intent.transition.validate_contract(predecessor, successor);
        if !transition_validation.accepted
            || predecessor.memory_space_id != intent.memory_space_id
            || predecessor.factual_owner_id != intent.factual_owner_id
        {
            return Err(Error::config(
                "long_term_control_revision",
                format!(
                    "material transition binding rejected: {:?}",
                    transition_validation.failures
                ),
            ));
        }
        let mut revision = Self {
            schema_version: LONG_TERM_CONTROL_SCHEMA_VERSION,
            revision_id: intent.revision_id,
            memory_space_id: intent.memory_space_id,
            factual_owner_id: intent.factual_owner_id,
            operation: intent.operation,
            basis: intent.basis,
            invalidation_reason_code: intent.invalidation_reason_code,
            transition: intent.transition,
            predecessor_material_digest: predecessor.content_digest.clone(),
            successor_material_digest: successor.map(|material| material.content_digest.clone()),
            governed_evidence_refs: intent.governed_evidence_refs,
            reason: intent.reason,
            actor_subject_id: intent.actor_subject_id,
            created_at: intent.created_at,
            content_digest: String::new(),
        };
        revision.content_digest = revision.canonical_content_digest()?;
        Ok(revision)
    }

    pub fn canonical_content_digest(&self) -> Result<String> {
        #[derive(Serialize)]
        struct DigestInput<'a> {
            schema_version: u32,
            revision_id: &'a str,
            memory_space_id: &'a str,
            factual_owner_id: &'a str,
            operation: LongTermControlOperation,
            basis: &'a LongTermTransitionBasis,
            invalidation_reason_code: Option<LongTermInvalidationReasonCode>,
            transition: &'a GovernedOwnerTransition,
            predecessor_material_digest: &'a str,
            successor_material_digest: Option<&'a str>,
            governed_evidence_refs: &'a [GovernedOwnerRevisionRef],
            reason: &'a str,
            actor_subject_id: Option<&'a str>,
            created_at: u64,
        }
        let encoded = crate::compact_runtime::json::to_vec(&DigestInput {
            schema_version: self.schema_version,
            revision_id: &self.revision_id,
            memory_space_id: &self.memory_space_id,
            factual_owner_id: &self.factual_owner_id,
            operation: self.operation,
            basis: &self.basis,
            invalidation_reason_code: self.invalidation_reason_code,
            transition: &self.transition,
            predecessor_material_digest: &self.predecessor_material_digest,
            successor_material_digest: self.successor_material_digest.as_deref(),
            governed_evidence_refs: &self.governed_evidence_refs,
            reason: &self.reason,
            actor_subject_id: self.actor_subject_id.as_deref(),
            created_at: self.created_at,
        })
        .map_err(|error| Error::config("long_term_control_revision", error.to_string()))?;
        let mut hasher = Sha256::new();
        hash_control_field(&mut hasher, b"long_term_control_revision_v5");
        hash_control_field(&mut hasher, &encoded);
        Ok(format!("{:x}", hasher.finalize()))
    }

    pub fn validate_contract(&self) -> Result<()> {
        self.basis.validate(&self.memory_space_id, self.operation)?;
        if self.schema_version != LONG_TERM_CONTROL_SCHEMA_VERSION
            || self.revision_id.trim().is_empty()
            || self.memory_space_id.trim().is_empty()
            || self.factual_owner_id.trim().is_empty()
            || self.factual_owner_id != self.memory_space_id
            || self.reason.trim().is_empty()
            || self.created_at == 0
            || self.transition.terminated_at < self.created_at
            || (self.operation == LongTermControlOperation::Invalidate)
                != self.invalidation_reason_code.is_some()
            || !is_control_sha256(&self.predecessor_material_digest)
            || self
                .successor_material_digest
                .as_ref()
                .is_some_and(|digest| !is_control_sha256(digest))
            || self.transition.successor.is_some() != self.successor_material_digest.is_some()
            || self
                .governed_evidence_refs
                .windows(2)
                .any(|pair| pair[0] >= pair[1])
            || self.canonical_content_digest().ok().as_deref() != Some(self.content_digest.as_str())
        {
            return Err(Error::config(
                "long_term_control_revision",
                "typed control revision contract is invalid",
            ));
        }
        Ok(())
    }
}

fn hash_control_field(hasher: &mut Sha256, value: &[u8]) {
    hasher.update((value.len() as u64).to_be_bytes());
    hasher.update(value);
}

fn is_control_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LongTermMemoryTombstone {
    pub schema_version: u32,
    pub tombstone_id: String,
    pub record_id: String,
    pub operation: LongTermControlOperation,
    pub last_owner_revision: u64,
    pub last_source_revision: Option<u64>,
    pub previous_digest: String,
    pub source_scope: LongTermTombstoneScope,
    pub subject_visibility: MemorySubjectVisibilityPolicy,
    pub reason: String,
    pub factual_owner_id: MemorySpaceId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor_subject_id: Option<SubjectId>,
    pub memory_space_id: String,
    pub created_at: u64,
}

impl LongTermMemoryTombstone {
    pub fn permits_chat(&self, chat: &str) -> bool {
        self.source_scope
            .permits(&self.memory_space_id, &self.record_id, chat)
    }

    pub fn validate_contract(&self) -> Result<()> {
        if self.schema_version != LONG_TERM_CONTROL_TOMBSTONE_SCHEMA_VERSION
            || self.tombstone_id.trim().is_empty()
            || self.tombstone_id != self.tombstone_id.trim()
            || self.record_id.trim().is_empty()
            || self.record_id != self.record_id.trim()
            || !matches!(
                self.operation,
                LongTermControlOperation::Supersede
                    | LongTermControlOperation::Delete
                    | LongTermControlOperation::ForgetByQuery
            )
            || self.last_owner_revision == 0
            || !is_control_sha256(&self.previous_digest)
            || !self.source_scope.valid()
            || self.subject_visibility.validate_canonical().is_err()
            || self.reason.trim().is_empty()
            || self.reason != self.reason.trim()
            || self.factual_owner_id.trim().is_empty()
            || self.factual_owner_id != self.factual_owner_id.trim()
            || self.factual_owner_id != self.memory_space_id
            || self.memory_space_id.trim().is_empty()
            || self.memory_space_id != self.memory_space_id.trim()
            || self.created_at == 0
        {
            return Err(Error::config(
                "long_term_control_tombstone",
                "typed tombstone identity, operation, digest, scope, reason, or time is invalid",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryLongTermGovernancePolicy {
    pub schema_version: u32,
    pub policy_revision: u64,
    pub memory_space_id: String,
    pub policy_id: String,
    pub kind: String,
    pub selector: MemoryGovernanceSelector,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<MemoryGovernanceSuppressionDuration>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<u64>,
    pub reason: String,
    pub created_at: u64,
    pub updated_at: u64,
}

impl MemoryLongTermGovernancePolicy {
    pub fn validate_contract(&self) -> Result<()> {
        if self.schema_version != LONG_TERM_CONTROL_SCHEMA_VERSION
            || self.policy_revision == 0
            || [
                &self.memory_space_id,
                &self.policy_id,
                &self.kind,
                &self.reason,
            ]
            .iter()
            .any(|value| value.is_empty() || value.trim() != value.as_str())
            || self.created_at == 0
            || self.updated_at < self.created_at
        {
            return Err(Error::config(
                "long_term_policy_contract",
                "long-term governance policy structure is invalid",
            ));
        }
        Ok(())
    }

    pub fn effective_at(&self, now_secs: u64) -> bool {
        if self.expires_at.is_some_and(|until| now_secs >= until) {
            return false;
        }
        !matches!(self.duration, Some(MemoryGovernanceSuppressionDuration::UntilUnixSecs(until)) if now_secs >= until)
    }

    pub fn matches_candidate(
        &self,
        memory_space_id: Option<&str>,
        subject_id: Option<&str>,
        kind: &LongTermMemoryKind,
        topic: &str,
        source_chat_id: Option<&str>,
        source_scope: LongTermMemorySourceScope,
    ) -> bool {
        selector_matches_candidate(
            &self.selector,
            memory_space_id,
            subject_id,
            kind,
            topic,
            source_chat_id,
            source_scope,
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryGovernancePolicyMutationReport {
    pub accepted: bool,
    pub dry_run: bool,
    pub operation: &'static str,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy_id: Option<String>,
    pub affected_future_writes: String,
    pub policy_decision: MemoryLongTermControlDecision,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audit_event_id: Option<String>,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LongTermMemoryControlAuditEvent {
    pub schema_version: u32,
    pub event_id: String,
    pub transaction_id: String,
    pub operation: LongTermControlOperation,
    pub effects: Vec<ControlEffectRef>,
    pub reason: String,
    pub factual_owner_id: MemorySpaceId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor_subject_id: Option<SubjectId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_space_id: Option<String>,
    pub created_at: u64,
}

impl LongTermMemoryControlAuditEvent {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        event_id: impl Into<String>,
        transaction_id: impl Into<String>,
        operation: LongTermControlOperation,
        mut effects: Vec<ControlEffectRef>,
        reason: impl Into<String>,
        factual_owner_id: MemorySpaceId,
        actor_subject_id: Option<SubjectId>,
        memory_space_id: impl Into<String>,
        created_at: u64,
    ) -> Self {
        effects.compact_sort();
        effects.dedup();
        Self {
            schema_version: LONG_TERM_CONTROL_SCHEMA_VERSION,
            event_id: event_id.into(),
            transaction_id: transaction_id.into(),
            operation,
            effects,
            reason: reason.into(),
            factual_owner_id,
            actor_subject_id,
            memory_space_id: Some(memory_space_id.into()),
            created_at,
        }
    }

    pub fn bind_canonical_event_id(&mut self) -> Result<()> {
        self.effects.compact_sort();
        self.effects.dedup();
        let identity = crate::compact_runtime::json::to_vec(&(
            self.schema_version,
            self.operation,
            &self.effects,
            &self.reason,
            &self.factual_owner_id,
            &self.actor_subject_id,
            &self.memory_space_id,
            self.created_at,
        ))
        .map_err(|error| {
            Error::config(
                "long_term_control_audit_identity",
                format!("cannot canonicalize audit identity: {error}"),
            )
        })?;
        self.event_id = format!("ltma-{:x}", Sha256::digest(identity));
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ControlEffectRef {
    Revision {
        revision_id: String,
        transition: GovernedOwnerTransition,
        factual_owner_id: MemorySpaceId,
    },
    Tombstone {
        tombstone_id: String,
        record_id: String,
        factual_owner_id: MemorySpaceId,
        owner_revision: u64,
        source_revision: Option<u64>,
    },
    Policy {
        policy_id: String,
        factual_owner_id: MemorySpaceId,
        policy_revision: u64,
        deleted: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LongTermVersionOwnerSnapshot {
    pub head: LongTermMemoryHeadManifest,
    pub retained_materials: Vec<LongTermMemoryVersionMaterial>,
    pub transitions: Vec<GovernedOwnerTransition>,
}

impl LongTermVersionOwnerSnapshot {
    fn current_material(
        &self,
        lease: LongTermVersionRetentionLease,
    ) -> Result<&LongTermMemoryVersionMaterial> {
        let validation = super::long_term_version::validate_long_term_version_head_closure(
            &self.head,
            &self.retained_materials,
            &self.transitions,
            lease.max_retained_revisions_per_owner(),
        );
        if !validation.accepted || self.head.terminal_transition_ref.is_some() {
            return Err(Error::config(
                "long_term_version_snapshot",
                format!(
                    "exact active owner closure rejected: {:?}",
                    validation.failures
                ),
            ));
        }
        self.retained_materials
            .iter()
            .find(|material| {
                material.owner_ref == self.head.owner_ref
                    && material.owner_revision == self.head.current_revision
            })
            .ok_or_else(|| {
                Error::config(
                    "long_term_version_snapshot",
                    "current material is missing from the exact owner closure",
                )
            })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LongTermMemoryHumanConfirmationAuthority {
    memory_space_id: MemorySpaceId,
    actor_subject_id: SubjectId,
}

impl LongTermMemoryHumanConfirmationAuthority {
    pub fn try_from_registry(registry: &SubjectRegistry, actor_subject_id: &str) -> Result<Self> {
        let validation = registry.validate_contract();
        if !validation.accepted {
            return Err(Error::config(
                "long_term_human_confirmation_authority",
                format!("SubjectRegistry contract rejected: {}", validation.reason),
            ));
        }
        if actor_subject_id.trim().is_empty() || actor_subject_id != actor_subject_id.trim() {
            return Err(Error::config(
                "long_term_human_confirmation_authority",
                "human confirmation actor must be an exact canonical SubjectId",
            ));
        }
        let actor = registry.subject(actor_subject_id).ok_or_else(|| {
            Error::config(
                "long_term_human_confirmation_authority",
                "human confirmation actor is absent from the exact SubjectRegistry",
            )
        })?;
        if actor.subject_id != actor_subject_id
            || actor.kind != SubjectKind::HumanUser
            || actor.lifecycle_state != SubjectLifecycleState::Active
        {
            return Err(Error::config(
                "long_term_human_confirmation_authority",
                "human confirmation requires the exact active HumanUser subject",
            ));
        }
        Ok(Self {
            memory_space_id: registry.memory_space_id.clone(),
            actor_subject_id: actor_subject_id.to_string(),
        })
    }

    pub fn memory_space_id(&self) -> &str {
        &self.memory_space_id
    }

    pub fn actor_subject_id(&self) -> &str {
        &self.actor_subject_id
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LongTermMemoryVersionMutationIntent {
    pub control_revision_intent: LongTermMemoryControlRevisionIntent,
    pub successor_projection: Option<LongTermMemoryEntry>,
    pub human_confirmation_authority: Option<LongTermMemoryHumanConfirmationAuthority>,
    pub audit_transaction_id: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoundLongTermVersionRetention {
    AppendSuccessor,
    StartSuccessorOwner,
    RetainOperatorOnly,
    PurgeOwner,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoundLongTermVersionReportIdentity {
    pub operation: LongTermControlOperation,
    pub predecessor: GovernedOwnerRevisionRef,
    pub successor: Option<GovernedOwnerRevisionRef>,
    pub predecessor_material_digest: String,
    pub successor_material_digest: Option<String>,
    pub control_revision_id: String,
    pub tombstone_id: Option<String>,
    pub audit_event_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoundVersionMutation {
    pub effective_at: u64,
    pub predecessor_material: LongTermMemoryVersionMaterial,
    pub successor_material: Option<LongTermMemoryVersionMaterial>,
    pub control_revision: LongTermMemoryControlRevision,
    pub tombstone: Option<LongTermMemoryTombstone>,
    pub audit: LongTermMemoryControlAuditEvent,
    pub retention: BoundLongTermVersionRetention,
    pub report_identity: BoundLongTermVersionReportIdentity,
}

pub fn bind_long_term_version_mutation(
    intent: LongTermMemoryVersionMutationIntent,
    snapshot: &LongTermVersionOwnerSnapshot,
    lease: LongTermVersionRetentionLease,
) -> Result<BoundVersionMutation> {
    intent.control_revision_intent.validate_contract()?;
    if intent.audit_transaction_id.trim().is_empty()
        || intent.audit_transaction_id != intent.audit_transaction_id.trim()
    {
        return Err(Error::config(
            "long_term_version_mutation",
            "audit transaction identity must be canonical and non-empty",
        ));
    }

    let predecessor = snapshot.current_material(lease)?.clone();
    let human_confirmation_authority = intent.human_confirmation_authority;
    let control_intent = intent.control_revision_intent;
    if human_confirmation_authority
        .as_ref()
        .is_some_and(|authority| {
            control_intent.operation != LongTermControlOperation::Correct
                || control_intent.actor_subject_id.as_deref() != Some(authority.actor_subject_id())
                || control_intent.memory_space_id != authority.memory_space_id()
        })
    {
        return Err(Error::config(
            "long_term_human_confirmation_authority",
            "human confirmation authority must bind the exact actor of a Correct transition",
        ));
    }
    if control_intent.memory_space_id != predecessor.memory_space_id
        || control_intent.factual_owner_id != predecessor.factual_owner_id
        || control_intent.transition.predecessor != predecessor.owner_revision_ref()
    {
        return Err(Error::config(
            "long_term_version_mutation",
            "control intent differs from the exact predecessor scope or revision",
        ));
    }

    let operation = control_intent.operation;
    let successor_required = matches!(
        operation,
        LongTermControlOperation::Refresh
            | LongTermControlOperation::Correct
            | LongTermControlOperation::Supersede
            | LongTermControlOperation::MarkStale
            | LongTermControlOperation::ChangeScope
            | LongTermControlOperation::ChangePrivacy
    );
    let terminal_without_successor = matches!(
        operation,
        LongTermControlOperation::Invalidate
            | LongTermControlOperation::Delete
            | LongTermControlOperation::ForgetByQuery
    );
    if successor_required != intent.successor_projection.is_some()
        || (!successor_required && !terminal_without_successor)
    {
        return Err(Error::config(
            "long_term_version_mutation",
            "operation and successor projection do not form a supported owner transition",
        ));
    }
    if operation == LongTermControlOperation::Invalidate
        && (control_intent.governed_evidence_refs.is_empty()
            || control_intent.actor_subject_id.is_none()
            || control_intent.invalidation_reason_code.is_none())
    {
        return Err(Error::config(
            "long_term_version_invalidation",
            "invalidation requires a typed reason, governed evidence and actor",
        ));
    }

    let effective_at =
        control_intent
            .created_at
            .max(
                predecessor
                    .origin
                    .valid_from
                    .checked_add(1)
                    .ok_or_else(|| {
                        Error::config(
                            "long_term_version_mutation",
                            "predecessor validity time cannot advance without overflow",
                        )
                    })?,
            );
    let mut governed_evidence_refs = match operation {
        LongTermControlOperation::Correct | LongTermControlOperation::Supersede => {
            control_intent.governed_evidence_refs.clone()
        }
        LongTermControlOperation::Refresh => {
            if control_intent.governed_evidence_refs.is_empty() {
                predecessor.governed_evidence_refs.clone()
            } else {
                control_intent.governed_evidence_refs.clone()
            }
        }
        LongTermControlOperation::MarkStale
        | LongTermControlOperation::ChangeScope
        | LongTermControlOperation::ChangePrivacy
        | LongTermControlOperation::Invalidate
        | LongTermControlOperation::Delete
        | LongTermControlOperation::ForgetByQuery
        | LongTermControlOperation::PolicySuppress
        | LongTermControlOperation::PolicyPause
        | LongTermControlOperation::PolicyResume
        | LongTermControlOperation::PolicyRemoveSuppression => {
            predecessor.governed_evidence_refs.clone()
        }
    };
    governed_evidence_refs.compact_sort();
    governed_evidence_refs.dedup();
    let mut successor_material = intent
        .successor_projection
        .as_ref()
        .map(|successor| {
            LongTermMemoryVersionMaterial::from_current_projection(
                &predecessor.memory_space_id,
                &predecessor.factual_owner_id,
                successor,
                effective_at,
                Some(predecessor.owner_revision_ref()),
                governed_evidence_refs.clone(),
            )
        })
        .transpose()?;

    if let Some(successor) = successor_material.as_mut() {
        let correction_evidence = match operation {
            LongTermControlOperation::Correct => {
                let actor_subject_id =
                    control_intent.actor_subject_id.clone().ok_or_else(|| {
                        Error::config(
                            "long_term_correction_evidence",
                            "Correct requires an explicit scoped actor",
                        )
                    })?;
                Some(LongTermMemoryCorrectionEvidence::try_new(
                    control_intent.memory_space_id.clone(),
                    actor_subject_id,
                    control_intent.transition.predecessor.clone(),
                    successor.owner_revision_ref(),
                    LongTermMemoryCorrectionLifecycle::Correct,
                    control_intent.created_at,
                    control_intent.revision_id.clone(),
                )?)
            }
            _ if successor.governed_content.content == predecessor.governed_content.content => {
                predecessor.governed_content.correction_evidence.clone()
            }
            _ => None,
        };
        let confirmation_evidence = match operation {
            LongTermControlOperation::Correct => human_confirmation_authority
                .map(|_| {
                    LongTermMemoryHumanConfirmationEvidence::try_new(
                        correction_evidence
                            .clone()
                            .expect("Correct always creates correction evidence"),
                    )
                })
                .transpose()?,
            _ if successor.governed_content.content == predecessor.governed_content.content
                && predecessor
                    .governed_content
                    .confirmation_evidence
                    .as_ref()
                    .is_some_and(|evidence| {
                        intent
                            .successor_projection
                            .as_ref()
                            .and_then(|projection| projection.last_confirmed_at)
                            == Some(evidence.confirmed_at)
                    }) =>
            {
                predecessor.governed_content.confirmation_evidence.clone()
            }
            _ => None,
        };
        successor.governed_content.correction_evidence = correction_evidence;
        successor.governed_content.confirmation_evidence = confirmation_evidence;
        successor.content_digest = successor.canonical_content_digest()?;
    }

    let retention = match operation {
        LongTermControlOperation::Supersede => {
            if successor_material
                .as_ref()
                .is_none_or(|successor| successor.owner_revision != 1)
            {
                return Err(Error::config(
                    "long_term_version_mutation",
                    "supersede requires a revision-one successor owner",
                ));
            }
            BoundLongTermVersionRetention::StartSuccessorOwner
        }
        LongTermControlOperation::Invalidate => BoundLongTermVersionRetention::RetainOperatorOnly,
        LongTermControlOperation::Delete | LongTermControlOperation::ForgetByQuery => {
            BoundLongTermVersionRetention::PurgeOwner
        }
        _ => {
            if snapshot.retained_materials.len() >= lease.max_retained_revisions_per_owner() {
                return Err(Error::config(
                    "long_term_version_retention",
                    "request-pinned retention limit is exhausted",
                ));
            }
            BoundLongTermVersionRetention::AppendSuccessor
        }
    };

    let control_revision = LongTermMemoryControlRevision::bind(
        control_intent,
        &predecessor,
        successor_material.as_ref(),
    )?;
    if control_revision.transition.terminated_at != effective_at {
        return Err(Error::config(
            "long_term_version_mutation",
            "control revision did not bind the exact monotonic effective time",
        ));
    }

    let tombstone = if matches!(
        operation,
        LongTermControlOperation::Supersede
            | LongTermControlOperation::Delete
            | LongTermControlOperation::ForgetByQuery
    ) {
        let tombstone_id = canonical_long_term_tombstone_id(
            operation,
            &predecessor,
            &control_revision.revision_id,
            effective_at,
        )?;
        let tombstone = LongTermMemoryTombstone {
            schema_version: LONG_TERM_CONTROL_TOMBSTONE_SCHEMA_VERSION,
            tombstone_id,
            record_id: predecessor.owner_ref.owner_id.clone(),
            operation,
            last_owner_revision: predecessor.owner_revision,
            last_source_revision: predecessor.governed_content.source_revision,
            previous_digest: predecessor.content_digest.clone(),
            source_scope: LongTermTombstoneScope::from_owner(&predecessor)?,
            subject_visibility: predecessor.subject_visibility.clone(),
            reason: control_revision.reason.clone(),
            factual_owner_id: predecessor.factual_owner_id.clone(),
            actor_subject_id: control_revision.actor_subject_id.clone(),
            memory_space_id: predecessor.memory_space_id.clone(),
            created_at: effective_at,
        };
        tombstone.validate_contract()?;
        Some(tombstone)
    } else {
        None
    };

    let mut effects = vec![ControlEffectRef::Revision {
        revision_id: control_revision.revision_id.clone(),
        transition: control_revision.transition.clone(),
        factual_owner_id: control_revision.factual_owner_id.clone(),
    }];
    if let Some(tombstone) = &tombstone {
        effects.push(ControlEffectRef::Tombstone {
            tombstone_id: tombstone.tombstone_id.clone(),
            record_id: tombstone.record_id.clone(),
            factual_owner_id: tombstone.factual_owner_id.clone(),
            owner_revision: tombstone.last_owner_revision,
            source_revision: tombstone.last_source_revision,
        });
    }
    let mut audit = LongTermMemoryControlAuditEvent::new(
        "pending",
        intent.audit_transaction_id,
        operation,
        effects,
        control_revision.reason.clone(),
        predecessor.factual_owner_id.clone(),
        control_revision.actor_subject_id.clone(),
        predecessor.memory_space_id.clone(),
        control_revision.created_at,
    );
    audit.bind_canonical_event_id()?;

    let report_identity = BoundLongTermVersionReportIdentity {
        operation,
        predecessor: control_revision.transition.predecessor.clone(),
        successor: control_revision.transition.successor.clone(),
        predecessor_material_digest: control_revision.predecessor_material_digest.clone(),
        successor_material_digest: control_revision.successor_material_digest.clone(),
        control_revision_id: control_revision.revision_id.clone(),
        tombstone_id: tombstone
            .as_ref()
            .map(|tombstone| tombstone.tombstone_id.clone()),
        audit_event_id: audit.event_id.clone(),
    };
    Ok(BoundVersionMutation {
        effective_at,
        predecessor_material: predecessor,
        successor_material,
        control_revision,
        tombstone,
        audit,
        retention,
        report_identity,
    })
}

pub fn bind_long_term_control_audit_batch(
    transaction_id: &str,
    audits: &[LongTermMemoryControlAuditEvent],
) -> Result<Vec<LongTermMemoryControlAuditEvent>> {
    if transaction_id.trim().is_empty() || transaction_id != transaction_id.trim() {
        return Err(Error::config(
            "long_term_control_audit_batch",
            "canonical transaction identity is required",
        ));
    }
    type AuditGroupKey = (
        LongTermControlOperation,
        String,
        SubjectId,
        Option<SubjectId>,
        String,
        u64,
    );
    let mut groups = BTreeMap::<AuditGroupKey, Vec<ControlEffectRef>>::new();
    for audit in audits {
        let memory_space_id = audit.memory_space_id.clone().ok_or_else(|| {
            Error::config(
                "long_term_control_audit_batch",
                "bound audit is missing its memory space",
            )
        })?;
        let mut canonical = audit.clone();
        canonical.bind_canonical_event_id()?;
        if canonical.event_id != audit.event_id || audit.effects.is_empty() {
            return Err(Error::config(
                "long_term_control_audit_batch",
                "input audit is not canonically bound to exact effects",
            ));
        }
        groups
            .entry((
                audit.operation,
                audit.reason.clone(),
                audit.factual_owner_id.clone(),
                audit.actor_subject_id.clone(),
                memory_space_id,
                audit.created_at,
            ))
            .or_default()
            .extend(audit.effects.iter().cloned());
    }

    let mut bound = Vec::with_capacity(groups.len());
    for ((operation, reason, owner, actor, memory_space_id, created_at), effects) in groups {
        let mut audit = LongTermMemoryControlAuditEvent::new(
            "pending",
            transaction_id,
            operation,
            effects,
            reason,
            owner,
            actor,
            memory_space_id,
            created_at,
        );
        audit.bind_canonical_event_id()?;
        bound.push(audit);
    }
    bound.compact_sort_by(|left, right| left.event_id.cmp(&right.event_id));
    Ok(bound)
}

fn canonical_long_term_tombstone_id(
    operation: LongTermControlOperation,
    predecessor: &LongTermMemoryVersionMaterial,
    control_revision_id: &str,
    effective_at: u64,
) -> Result<String> {
    let encoded = crate::compact_runtime::json::to_vec(&(
        operation,
        predecessor.owner_revision_ref(),
        &predecessor.content_digest,
        control_revision_id,
        effective_at,
    ))
    .map_err(|error| Error::config("long_term_control_tombstone", error.to_string()))?;
    let mut hasher = Sha256::new();
    hash_control_field(&mut hasher, b"long_term_control_tombstone_v5");
    hash_control_field(&mut hasher, &encoded);
    Ok(format!("ltmt-{:x}", hasher.finalize()))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LongTermControlPostImageClosure {
    pub transaction_id: String,
    pub operation: LongTermControlOperation,
    pub memory_space_id: String,
    pub factual_owner_id: MemorySpaceId,
    pub actor_subject_id: Option<SubjectId>,
    pub owner_records: Vec<LongTermMemoryVersionMaterialImage>,
    pub revisions: Vec<GovernedDocumentImage<LongTermMemoryControlRevision>>,
    pub tombstones: Vec<GovernedDocumentImage<LongTermMemoryTombstone>>,
    pub policies: Vec<GovernedDocumentImage<MemoryLongTermGovernancePolicy>>,
    pub audits: Vec<GovernedDocumentImage<LongTermMemoryControlAuditEvent>>,
}

pub fn validate_long_term_control_post_image(
    closure: &LongTermControlPostImageClosure,
) -> GovernedPostImageValidation {
    let memory_space_id = closure.memory_space_id.trim();
    let factual_owner_id = closure.factual_owner_id.trim();
    let mut failures = Vec::new();
    if memory_space_id.is_empty()
        || factual_owner_id.is_empty()
        || closure.transaction_id.trim().is_empty()
    {
        failures.push("long_term_control_transaction_scope_invalid".to_string());
        return GovernedPostImageValidation::from_failures(failures);
    }

    let mut owners = BTreeMap::new();
    for image in &closure.owner_records {
        let logical_id = image
            .observed_owner_ref()
            .map(|owner_ref| owner_ref.owner_id.as_str())
            .unwrap_or_default();
        if !image.has_exact_physical_closure(memory_space_id, factual_owner_id) {
            failures.push("long_term_control_owner_physical_key_drift".to_string());
        }
        if image.before != image.after
            && !revision_is_exact_successor(
                image.before.as_ref().map(|owner| owner.owner_revision),
                image.after.as_ref().map(|owner| owner.owner_revision),
            )
        {
            failures.push("long_term_control_owner_revision_successor_drift".to_string());
        }
        if owners.insert(logical_id.to_string(), image).is_some() {
            failures.push("long_term_control_owner_duplicate".to_string());
        }
    }

    let mut expected_effects = Vec::new();
    for image in &closure.revisions {
        let Some(revision) = image.after.as_ref() else {
            failures.push("long_term_control_revision_delete_forbidden".to_string());
            continue;
        };
        if image.before.is_some() {
            failures.push("long_term_control_revision_append_only_violation".to_string());
        }
        validate_control_physical_key(
            image,
            memory_space_id,
            LONG_TERM_CONTROL_REVISION_NAMESPACE,
            &revision.revision_id,
            "long_term_control_revision_physical_key_drift",
            &mut failures,
        );
        if revision.validate_contract().is_err() {
            failures.push("long_term_control_revision_schema_version_drift".to_string());
        }
        if revision.operation != closure.operation
            || revision.memory_space_id != memory_space_id
            || revision.factual_owner_id != factual_owner_id
            || revision.actor_subject_id != closure.actor_subject_id
        {
            failures.push("long_term_control_revision_operation_scope_drift".to_string());
        }
        let before_owner = owners
            .get(&revision.transition.predecessor.owner_ref.owner_id)
            .and_then(|owner| owner.before.as_ref());
        let after_owner = revision
            .transition
            .successor
            .as_ref()
            .and_then(|successor| {
                owners
                    .get(&successor.owner_ref.owner_id)
                    .and_then(|owner| owner.after.as_ref())
            });
        if before_owner.is_none_or(|owner| {
            owner.owner_revision_ref() != revision.transition.predecessor
                || owner.content_digest != revision.predecessor_material_digest
        }) || match (
            revision.transition.successor.as_ref(),
            revision.successor_material_digest.as_ref(),
            after_owner,
        ) {
            (Some(successor), Some(successor_digest), Some(owner)) => {
                owner.owner_revision_ref() != *successor
                    || owner.content_digest != *successor_digest
            }
            (None, None, None) => false,
            _ => true,
        } {
            failures.push("long_term_control_revision_owner_version_or_digest_drift".to_string());
        }
        match revision.operation {
            LongTermControlOperation::Correct => {
                let expected_actor = revision.actor_subject_id.as_deref();
                let expected_successor = revision.transition.successor.as_ref();
                let correction = after_owner
                    .and_then(|owner| owner.governed_content.correction_evidence.as_ref());
                if match (correction, expected_actor, expected_successor) {
                    (Some(evidence), Some(actor), Some(successor)) => {
                        evidence.validate_contract().is_err()
                            || evidence.memory_space_id != revision.memory_space_id
                            || evidence.actor_subject_id != actor
                            || evidence.predecessor != revision.transition.predecessor
                            || evidence.successor != *successor
                            || evidence.lifecycle != LongTermMemoryCorrectionLifecycle::Correct
                            || evidence.corrected_at != revision.created_at
                            || evidence.control_revision_id != revision.revision_id
                    }
                    _ => true,
                } {
                    failures.push("long_term_control_correction_evidence_drift".to_string());
                }
                if after_owner
                    .and_then(|owner| owner.governed_content.confirmation_evidence.as_ref())
                    .is_some_and(|confirmation| {
                        confirmation.validate_contract().is_err()
                            || Some(&confirmation.correction) != correction
                    })
                {
                    failures
                        .push("long_term_control_human_confirmation_evidence_drift".to_string());
                }
            }
            _ => {
                let before_correction = before_owner
                    .and_then(|owner| owner.governed_content.correction_evidence.as_ref());
                let after_correction = after_owner
                    .and_then(|owner| owner.governed_content.correction_evidence.as_ref());
                let before_confirmation = before_owner
                    .and_then(|owner| owner.governed_content.confirmation_evidence.as_ref());
                let after_confirmation = after_owner
                    .and_then(|owner| owner.governed_content.confirmation_evidence.as_ref());
                if (after_correction.is_some() && after_correction != before_correction)
                    || (after_confirmation.is_some() && after_confirmation != before_confirmation)
                {
                    failures.push(
                        "long_term_control_non_correction_evidence_forgery_forbidden".to_string(),
                    );
                }
            }
        }
        expected_effects.push(ControlEffectRef::Revision {
            revision_id: revision.revision_id.clone(),
            transition: revision.transition.clone(),
            factual_owner_id: revision.factual_owner_id.clone(),
        });
    }

    for image in &closure.tombstones {
        let Some(tombstone) = image.after.as_ref() else {
            failures.push("long_term_control_tombstone_delete_forbidden".to_string());
            continue;
        };
        if image.before.is_some() {
            failures.push("long_term_control_tombstone_append_only_violation".to_string());
        }
        validate_control_physical_key(
            image,
            memory_space_id,
            LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
            &tombstone.record_id,
            "long_term_control_tombstone_physical_key_drift",
            &mut failures,
        );
        if tombstone.validate_contract().is_err() {
            failures.push("long_term_control_tombstone_schema_version_drift".to_string());
        }
        if tombstone.operation != closure.operation
            || tombstone.memory_space_id != memory_space_id
            || tombstone.factual_owner_id != factual_owner_id
            || tombstone.actor_subject_id != closure.actor_subject_id
        {
            failures.push("long_term_control_tombstone_operation_scope_drift".to_string());
        }
        match owners
            .get(&tombstone.record_id)
            .and_then(|image| image.before.as_ref())
        {
            Some(owner)
                if owner.owner_revision == tombstone.last_owner_revision
                    && owner.governed_content.source_revision == tombstone.last_source_revision
                    && owner.content_digest == tombstone.previous_digest
                    && LongTermTombstoneScope::from_owner(owner)
                        .is_ok_and(|scope| scope == tombstone.source_scope)
                    && owner.subject_visibility == tombstone.subject_visibility => {}
            _ => failures
                .push("long_term_control_tombstone_owner_version_or_digest_drift".to_string()),
        }
        expected_effects.push(ControlEffectRef::Tombstone {
            tombstone_id: tombstone.tombstone_id.clone(),
            record_id: tombstone.record_id.clone(),
            factual_owner_id: tombstone.factual_owner_id.clone(),
            owner_revision: tombstone.last_owner_revision,
            source_revision: tombstone.last_source_revision,
        });
    }

    for image in &closure.policies {
        let policy = image.after.as_ref().or(image.before.as_ref());
        let Some(policy) = policy else {
            failures.push("long_term_control_policy_image_empty".to_string());
            continue;
        };
        validate_control_physical_key(
            image,
            memory_space_id,
            LONG_TERM_GOVERNANCE_POLICY_NAMESPACE,
            &policy.policy_id,
            "long_term_control_policy_physical_key_drift",
            &mut failures,
        );
        if policy.validate_contract().is_err()
            || policy.memory_space_id != memory_space_id
            || policy.selector.memory_space_id.as_deref() != Some(memory_space_id)
        {
            failures.push("long_term_control_policy_schema_or_scope_drift".to_string());
        }
        let before_revision = image.before.as_ref().map(|value| value.policy_revision);
        let after_revision = image.after.as_ref().map(|value| value.policy_revision);
        let revision_valid = match (before_revision, after_revision) {
            (None, Some(1)) => true,
            (Some(before), Some(after)) => before.checked_add(1) == Some(after),
            (Some(_), None) => true,
            _ => false,
        };
        if !revision_valid {
            failures.push("long_term_control_policy_revision_successor_drift".to_string());
        }
        expected_effects.push(ControlEffectRef::Policy {
            policy_id: policy.policy_id.clone(),
            factual_owner_id: factual_owner_id.to_string(),
            policy_revision: image
                .after
                .as_ref()
                .map(|value| value.policy_revision)
                .unwrap_or(policy.policy_revision),
            deleted: image.after.is_none(),
        });
    }
    expected_effects.compact_sort();
    if expected_effects.windows(2).any(|pair| pair[0] == pair[1]) {
        failures.push("long_term_control_effect_duplicate".to_string());
    }

    if closure.audits.len() != 1 {
        failures.push("long_term_control_exactly_one_audit_required".to_string());
    }
    for image in &closure.audits {
        let Some(audit) = image.after.as_ref() else {
            failures.push("long_term_control_audit_missing".to_string());
            continue;
        };
        if image.before.is_some() {
            failures.push("long_term_control_audit_append_only_violation".to_string());
        }
        validate_control_physical_key(
            image,
            memory_space_id,
            LONG_TERM_CONTROL_AUDIT_NAMESPACE,
            &audit.event_id,
            "long_term_control_audit_physical_key_drift",
            &mut failures,
        );
        if audit.schema_version != LONG_TERM_CONTROL_SCHEMA_VERSION {
            failures.push("long_term_control_audit_schema_version_drift".to_string());
        }
        if audit.transaction_id != closure.transaction_id {
            failures.push("long_term_control_audit_transaction_drift".to_string());
        }
        if audit.operation != closure.operation {
            failures.push("long_term_control_audit_operation_drift".to_string());
        }
        if audit.memory_space_id.as_deref() != Some(memory_space_id)
            || audit.factual_owner_id != factual_owner_id
        {
            failures.push("long_term_control_audit_scope_drift".to_string());
        }
        if audit.actor_subject_id != closure.actor_subject_id {
            failures.push("long_term_control_audit_actor_drift".to_string());
        }
        let mut actual_effects = audit.effects.clone();
        actual_effects.compact_sort();
        let unique = actual_effects.iter().collect_btree_set();
        if unique.len() != actual_effects.len() || actual_effects != expected_effects {
            failures.push("long_term_control_audit_effect_exact_closure_drift".to_string());
        }
    }

    GovernedPostImageValidation::from_failures(failures)
}

fn validate_control_physical_key<T>(
    image: &GovernedDocumentImage<T>,
    memory_space_id: &str,
    namespace: &str,
    logical_id: &str,
    failure: &str,
    failures: &mut Vec<String>,
) {
    if scoped_long_term_control_storage_key(memory_space_id, namespace, logical_id)
        .map(|expected| image.physical_key != expected)
        .unwrap_or(true)
    {
        failures.push(failure.to_string());
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LongTermMemoryOwnerWrite {
    Put(Box<LongTermMemoryEntry>),
    Delete { record_id: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LongTermMemoryControlWrite {
    PutRevisionIntent(LongTermMemoryControlRevisionIntent),
    PutTombstone(LongTermMemoryTombstone),
    PutGovernancePolicy(MemoryLongTermGovernancePolicy),
    DeleteGovernancePolicy {
        policy_id: String,
        factual_owner_id: MemorySpaceId,
        policy_revision: u64,
    },
    AppendAudit(LongTermMemoryControlAuditEvent),
}

fn control_effects_from_writes(
    writes: &[LongTermMemoryControlWrite],
) -> Result<Vec<ControlEffectRef>> {
    let mut effects = writes
        .iter()
        .map(|write| {
            Ok(match write {
                LongTermMemoryControlWrite::PutRevisionIntent(revision) => {
                    Some(ControlEffectRef::Revision {
                        revision_id: revision.revision_id.clone(),
                        transition: revision.transition.clone(),
                        factual_owner_id: revision.factual_owner_id.clone(),
                    })
                }
                LongTermMemoryControlWrite::PutTombstone(tombstone) => {
                    Some(ControlEffectRef::Tombstone {
                        tombstone_id: tombstone.tombstone_id.clone(),
                        record_id: tombstone.record_id.clone(),
                        factual_owner_id: tombstone.factual_owner_id.clone(),
                        owner_revision: tombstone.last_owner_revision,
                        source_revision: tombstone.last_source_revision,
                    })
                }
                LongTermMemoryControlWrite::PutGovernancePolicy(policy) => {
                    Some(ControlEffectRef::Policy {
                        policy_id: policy.policy_id.clone(),
                        factual_owner_id: required_policy_factual_owner(&policy.selector)?,
                        policy_revision: policy.policy_revision,
                        deleted: false,
                    })
                }
                LongTermMemoryControlWrite::DeleteGovernancePolicy {
                    policy_id,
                    factual_owner_id,
                    policy_revision,
                } => Some(ControlEffectRef::Policy {
                    policy_id: policy_id.clone(),
                    factual_owner_id: factual_owner_id.clone(),
                    policy_revision: *policy_revision,
                    deleted: true,
                }),
                LongTermMemoryControlWrite::AppendAudit(_) => None,
            })
        })
        .collect::<Result<Vec<Option<_>>>>()?
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
    effects.compact_sort();
    effects.dedup();
    Ok(effects)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LongTermMemoryControlMutationPlan {
    pub report: MemoryLongTermMutationReport,
    pub owner_writes: Vec<LongTermMemoryOwnerWrite>,
    pub control_writes: Vec<LongTermMemoryControlWrite>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LongTermMemoryGovernancePolicyMutationPlan {
    pub report: MemoryGovernancePolicyMutationReport,
    pub control_writes: Vec<LongTermMemoryControlWrite>,
}

pub trait LongTermMemoryControlReadStore: Send + Sync {
    fn list_long_term_control_revisions(
        &self,
        record_id: &str,
        limit: usize,
    ) -> Result<Vec<LongTermMemoryControlRevision>>;
    fn get_long_term_control_tombstone(
        &self,
        record_id: &str,
    ) -> Result<Option<LongTermMemoryTombstone>>;
    fn list_long_term_control_tombstones(
        &self,
        limit: usize,
    ) -> Result<Vec<LongTermMemoryTombstone>>;
    fn list_long_term_governance_policies(
        &self,
        limit: usize,
    ) -> Result<Vec<MemoryLongTermGovernancePolicy>>;
    fn list_long_term_control_audit(
        &self,
        limit: usize,
    ) -> Result<Vec<LongTermMemoryControlAuditEvent>>;
}

pub(crate) trait LongTermMemoryControlStore: LongTermMemoryControlReadStore {
    fn put_long_term_control_revision_intent(
        &self,
        revision: &LongTermMemoryControlRevisionIntent,
    ) -> Result<()>;
    fn put_long_term_control_tombstone(&self, tombstone: &LongTermMemoryTombstone) -> Result<()>;
    fn put_long_term_governance_policy(
        &self,
        policy: &MemoryLongTermGovernancePolicy,
    ) -> Result<()>;
    fn delete_long_term_governance_policy(&self, policy_id: &str) -> Result<bool>;
    fn put_long_term_control_audit(&self, event: &LongTermMemoryControlAuditEvent) -> Result<()>;
    fn pending_long_term_control_revision_intents(
        &self,
        _record_id: &str,
    ) -> Result<Vec<LongTermMemoryControlRevisionIntent>> {
        Ok(Vec::new())
    }
}

fn lock_planning<T>(mutex: &Mutex<T>) -> Result<std::sync::MutexGuard<'_, T>> {
    mutex
        .lock()
        .map_err(|_| Error::config_code("long_term_control", "lock_poisoned"))
}

fn into_inner_planning<T>(mutex: Mutex<T>) -> Result<T> {
    mutex
        .into_inner()
        .map_err(|_| Error::config_code("long_term_control", "lock_poisoned"))
}

struct PlanningLongTermMemoryStore<'a> {
    inner: &'a dyn LongTermMemoryReadStore,
    overlay: Mutex<BTreeMap<String, Option<Box<LongTermMemoryEntry>>>>,
    writes: Mutex<Vec<LongTermMemoryOwnerWrite>>,
}

impl<'a> PlanningLongTermMemoryStore<'a> {
    fn new(inner: &'a dyn LongTermMemoryReadStore) -> Self {
        Self {
            inner,
            overlay: Mutex::new(BTreeMap::new()),
            writes: Mutex::new(Vec::new()),
        }
    }

    fn into_writes(self) -> Result<Vec<LongTermMemoryOwnerWrite>> {
        into_inner_planning(self.writes)
    }
}

impl LongTermMemoryStore for PlanningLongTermMemoryStore<'_> {
    fn upsert_many(&self, drafts: &[LongTermMemoryDraft], now_secs: u64) -> Result<usize> {
        let mut changed = 0usize;
        for draft in drafts {
            let Some(record_id) = draft.stable_id() else {
                continue;
            };
            let previous = LongTermMemoryStore::get(self, &record_id)?;
            match plan_long_term_memory_upsert(previous.as_ref(), draft, now_secs, None) {
                LongTermMemoryEntryPlan::Created(entry)
                | LongTermMemoryEntryPlan::Updated(entry) => {
                    lock_planning(&self.overlay)?.insert(record_id, Some(Box::new(entry.clone())));
                    lock_planning(&self.writes)?
                        .push(LongTermMemoryOwnerWrite::Put(Box::new(entry)));
                    changed = changed.saturating_add(1);
                }
                LongTermMemoryEntryPlan::Noop => {}
                LongTermMemoryEntryPlan::Rejected(reason) => {
                    return Err(Error::config(
                        "long_term_control_plan_upsert",
                        format!("owner upsert rejected: {reason:?}"),
                    ));
                }
            }
        }
        Ok(changed)
    }

    fn create_exact_owner(&self, entry: &LongTermMemoryEntry) -> Result<()> {
        if LongTermMemoryStore::get(self, &entry.id)?.is_some() {
            return Err(Error::config(
                "long_term_control_plan_exact_create",
                "exact owner creation requires an absent owner id",
            ));
        }
        lock_planning(&self.overlay)?.insert(entry.id.clone(), Some(Box::new(entry.clone())));
        lock_planning(&self.writes)?.push(LongTermMemoryOwnerWrite::Put(Box::new(entry.clone())));
        Ok(())
    }

    fn recall(
        &self,
        query: &str,
        source_chat_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<LongTermMemoryEntry>> {
        self.inner.recall(query, source_chat_id, limit)
    }

    fn get(&self, id: &str) -> Result<Option<LongTermMemoryEntry>> {
        if let Some(entry) = lock_planning(&self.overlay)?.get(id).cloned() {
            return Ok(entry.map(|value| *value));
        }
        self.inner.get(id)
    }

    fn mutate_owner(
        &self,
        id: &str,
        mutation: &LongTermMemoryOwnerMutation,
        now_secs: u64,
    ) -> Result<LongTermMemoryEntryPlan> {
        let Some(previous) = LongTermMemoryStore::get(self, id)? else {
            return Err(Error::config(
                "long_term_control_plan_owner_mutation",
                format!("owner record not found: {id}"),
            ));
        };
        let plan = plan_long_term_memory_owner_mutation(&previous, mutation, now_secs);
        if let LongTermMemoryEntryPlan::Updated(entry) | LongTermMemoryEntryPlan::Created(entry) =
            &plan
        {
            lock_planning(&self.overlay)?.insert(id.to_string(), Some(Box::new(entry.clone())));
            lock_planning(&self.writes)?
                .push(LongTermMemoryOwnerWrite::Put(Box::new(entry.clone())));
        }
        Ok(plan)
    }

    fn list(&self, limit: usize) -> Result<Vec<LongTermMemoryEntry>> {
        let mut entries = self
            .inner
            .list(usize::MAX)?
            .into_iter()
            .map(|entry| (entry.id.clone(), Box::new(entry)))
            .collect_btree_map();
        for (record_id, entry) in lock_planning(&self.overlay)?.iter() {
            match entry {
                Some(entry) => {
                    entries.insert(record_id.clone(), entry.clone());
                }
                None => {
                    entries.remove(record_id);
                }
            }
        }
        let mut entries = entries
            .into_values()
            .map(|entry| *entry)
            .collect::<Vec<_>>();
        entries.compact_sort_by_key(|entry| std::cmp::Reverse(entry.updated_at));
        entries.truncate(limit);
        Ok(entries)
    }

    fn delete(&self, id: &str) -> Result<bool> {
        if LongTermMemoryStore::get(self, id)?.is_none() {
            return Ok(false);
        }
        lock_planning(&self.overlay)?.insert(id.to_string(), None);
        lock_planning(&self.writes)?.push(LongTermMemoryOwnerWrite::Delete {
            record_id: id.to_string(),
        });
        Ok(true)
    }

    fn delete_slot(&self, slot: &LongTermMemorySlot) -> Result<bool> {
        let Some(id) = slot.stable_id() else {
            return Ok(false);
        };
        self.delete(&id)
    }

    fn count(&self) -> Result<usize> {
        Ok(LongTermMemoryStore::list(self, usize::MAX)?.len())
    }
}

#[cfg(test)]
mod digest_tests {
    use super::*;
    use crate::memory::{
        LongTermMemoryConfidence, LongTermMemoryFreshness, LongTermMemorySourceType,
        LongTermMemoryStaleHint,
    };

    fn owner_fixture() -> LongTermMemoryEntry {
        LongTermMemoryEntry {
            transcript_sources: Vec::new(),
            perception_sources: Vec::new(),
            control_barrier_scope_revision: None,

            id: "ltm-owner".to_string(),
            kind: LongTermMemoryKind::Fact,
            topic: "release-contract".to_string(),
            content: "The release requires governed evidence.".to_string(),
            keywords: vec!["release".to_string(), "governance".to_string()],
            privacy: MemoryPrivacyClass::SharedWithSubject,
            source_chat_id: Some("conversation-a".to_string()),
            source_type: LongTermMemorySourceType::Conversation,
            source_scope: LongTermMemorySourceScope::User,
            subject_visibility: MemorySubjectVisibilityPolicy::AllSubjects,
            provenance: crate::memory::LongTermMemoryProvenance {
                source_authority: crate::memory::MemoryEvidenceAuthority::UserAsserted,
                semantic_judgment_source: None,
            },
            confidence: LongTermMemoryConfidence::High,
            freshness: LongTermMemoryFreshness::Dynamic,
            stale_hint: LongTermMemoryStaleHint::ReviewBeforeUse,
            supporting_citations: vec!["transcript:turn-1".to_string()],
            canonical_entities: Vec::new(),
            evidence_count: 1,
            created_at: 10,
            updated_at: 20,
            observed_at: 15,
            last_confirmed_at: Some(20),
            source_revision: Some(7),
            owner_revision: 1,
            last_used_at: 0,
        }
    }

    #[test]
    fn canonical_owner_digest_changes_when_only_privacy_changes() {
        let baseline = owner_fixture();
        let mut changed = baseline.clone();
        changed.privacy = MemoryPrivacyClass::PublicRuntime;

        assert_ne!(
            digest_entry(&baseline).expect("baseline digest"),
            digest_entry(&changed).expect("changed digest")
        );
    }

    #[test]
    fn canonical_owner_digest_covers_governed_owner_contract() {
        let baseline = owner_fixture();
        let baseline_digest = digest_entry(&baseline).expect("baseline digest");
        let mut variants = Vec::new();

        let mut changed = baseline.clone();
        changed.content.push_str(" Updated.");
        variants.push(("content", changed));

        let mut changed = baseline.clone();
        changed.source_scope = LongTermMemorySourceScope::World;
        variants.push(("source_scope", changed));

        let mut changed = baseline.clone();
        changed.subject_visibility =
            MemorySubjectVisibilityPolicy::OnlySubjects(vec!["agent-a".to_string()]);
        variants.push(("subject_visibility", changed));

        let mut changed = baseline.clone();
        changed.supporting_citations = vec!["transcript:turn-2".to_string()];
        variants.push(("supporting_citations", changed));

        let mut changed = baseline.clone();
        changed.source_revision = changed.source_revision.map(|revision| revision + 1);
        variants.push(("source_revision", changed));

        let mut changed = baseline.clone();
        changed.source_type = LongTermMemorySourceType::ExternalObservation;
        variants.push(("source_type", changed));

        let mut changed = baseline.clone();
        changed.observed_at += 1;
        variants.push(("observed_at", changed));

        let mut changed = baseline.clone();
        changed.last_confirmed_at = changed.last_confirmed_at.map(|value| value + 1);
        variants.push(("last_confirmed_at", changed));

        for (field, changed) in variants {
            assert_ne!(
                baseline_digest,
                digest_entry(&changed).expect("changed digest"),
                "governed owner field missing from digest: {field}"
            );
        }
    }
}

mod forget_and_planning;
#[allow(unused_imports)]
use self::forget_and_planning::accepted_record_report;
#[allow(unused_imports)]
use self::forget_and_planning::apply_change_privacy;
#[allow(unused_imports)]
use self::forget_and_planning::apply_change_scope;
#[allow(unused_imports)]
use self::forget_and_planning::apply_correct;
#[allow(unused_imports)]
use self::forget_and_planning::apply_delete;
#[allow(unused_imports)]
use self::forget_and_planning::apply_forget_by_query;
#[allow(unused_imports)]
use self::forget_and_planning::apply_invalidate;
#[cfg(any(test, feature = "nonproduction-replay-harness"))]
#[allow(unused_imports)]
pub(crate) use self::forget_and_planning::apply_long_term_memory_control_mutation;
#[cfg(any(test, feature = "nonproduction-replay-harness"))]
#[allow(unused_imports)]
pub(crate) use self::forget_and_planning::apply_long_term_memory_governance_policy_mutation;
#[allow(unused_imports)]
use self::forget_and_planning::apply_mark_stale;
#[allow(unused_imports)]
use self::forget_and_planning::apply_owner_field_mutation;
#[allow(unused_imports)]
use self::forget_and_planning::apply_supersede;
#[allow(unused_imports)]
use self::forget_and_planning::confirmation_token_for;
#[allow(unused_imports)]
use self::forget_and_planning::control_revision_intent_for;
#[allow(unused_imports)]
use self::forget_and_planning::digest_entry;
#[allow(unused_imports)]
use self::forget_and_planning::entry_matches_transcript_ref;
#[allow(unused_imports)]
use self::forget_and_planning::extract_transcript_refs;
#[allow(unused_imports)]
pub use self::forget_and_planning::finish_long_term_memory_control_page;
#[allow(unused_imports)]
pub use self::forget_and_planning::get_long_term_memory_control_detail;
#[allow(unused_imports)]
use self::forget_and_planning::is_cjk;
#[allow(unused_imports)]
use self::forget_and_planning::is_tombstoned;
#[allow(unused_imports)]
pub use self::forget_and_planning::list_long_term_memory_control_page;
#[allow(unused_imports)]
use self::forget_and_planning::long_term_record_for_view;
#[allow(unused_imports)]
use self::forget_and_planning::long_term_record_id_from_derived_ref;
#[allow(unused_imports)]
use self::forget_and_planning::mutation_label;
#[allow(unused_imports)]
use self::forget_and_planning::normalize_policy_match_value;
#[allow(unused_imports)]
use self::forget_and_planning::normalize_wildcard_pattern;
#[allow(unused_imports)]
pub use self::forget_and_planning::plan_long_term_memory_control_mutation;
#[allow(unused_imports)]
use self::forget_and_planning::plan_long_term_memory_control_mutation_with_sinks;
#[allow(unused_imports)]
pub use self::forget_and_planning::plan_long_term_memory_control_page;
#[allow(unused_imports)]
pub use self::forget_and_planning::plan_long_term_memory_governance_policy_mutation;
#[allow(unused_imports)]
use self::forget_and_planning::plan_long_term_memory_governance_policy_mutation_with_sink;
#[allow(unused_imports)]
use self::forget_and_planning::record_report;
#[allow(unused_imports)]
use self::forget_and_planning::rejected_report;
#[allow(unused_imports)]
use self::forget_and_planning::remove_exact_policy;
#[allow(unused_imports)]
use self::forget_and_planning::required_policy_factual_owner;
#[allow(unused_imports)]
use self::forget_and_planning::required_policy_memory_space;
#[allow(unused_imports)]
use self::forget_and_planning::resolve_target;
#[allow(unused_imports)]
use self::forget_and_planning::selector_matches_candidate;
#[allow(unused_imports)]
use self::forget_and_planning::stable_id;
#[allow(unused_imports)]
use self::forget_and_planning::stable_text_id;
#[allow(unused_imports)]
use self::forget_and_planning::tombstone_for;
#[allow(unused_imports)]
use self::forget_and_planning::transcript_ref_matches;
#[allow(unused_imports)]
use self::forget_and_planning::validate_factual_owner_scope;
#[allow(unused_imports)]
use self::forget_and_planning::wildcard_match;
#[allow(unused_imports)]
use self::forget_and_planning::wildcard_match_normalized;
#[allow(unused_imports)]
use self::forget_and_planning::write_policy_audit;
#[allow(unused_imports)]
use self::forget_and_planning::write_record_audit;
#[allow(unused_imports)]
use self::forget_and_planning::PlanningLongTermMemoryControlStore;
#[allow(unused_imports)]
use self::forget_and_planning::ResolvedTarget;
