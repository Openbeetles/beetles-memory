#![cfg_attr(feature = "target-esp", allow(dead_code))]
use super::*;

/// Stable public operation labels for the Subject Soul lifecycle.
///
/// Hosts can branch on this value together with [`SubjectSoulLifecycleErrorKey`]
/// and never need to inspect an error message.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubjectSoulSdkOperation {
    Provision,
    Read,
    Export,
    Archive,
    Restore,
    Reset,
    Reseed,
    Delete,
    Project,
    EvidenceUpdate,
    SelfGovernedRevision,
}

/// Host-neutral failure boundary for SDK-owned Soul admission and Store closure.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SoulGovernanceSdkErrorDisposition {
    ContractRejected,
    RegistryRejected,
    AuthorityRejected,
    ExpectedStateConflict,
    OperationConflict,
    RepairRequired,
    CapacityRejected,
    StoreCommitRejected,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubjectSoulSdkError {
    pub operation: SubjectSoulSdkOperation,
    pub key: SubjectSoulLifecycleErrorKey,
    pub disposition: SoulGovernanceSdkErrorDisposition,
}

impl std::fmt::Display for SubjectSoulSdkError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "Subject Soul {:?} failed: {:?} ({:?})",
            self.operation, self.key, self.disposition
        )
    }
}

impl std::error::Error for SubjectSoulSdkError {}

pub type SubjectSoulSdkResult<T> = std::result::Result<T, SubjectSoulSdkError>;

/// Stable public operation labels for the subject-scoped procedural learning lifecycle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProceduralLearningSdkOperation {
    ProducerControl,
    IssueSubmissionCapability,
    WriteIntent,
    Project,
    FinalizeTurn,
    ApplyFeedback,
    ReadExperience,
    MutateExperience,
    Reconcile,
    ResumeReconciliation,
    Wake,
    Status,
    Archive,
    Delete,
}

/// Host-neutral typed failure keys. Message text is never a control surface.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProceduralLearningErrorKeyV1 {
    CapabilityUnavailable,
    RepairRequired,
    ScopeMismatch,
    ReceiptInvalid,
    EvidenceConflict,
    ConfirmationAuthorityInvalid,
    ProducerAuthorityRequired,
    ProducerAuthorityDenied,
    TransitionRequiresGovernance,
    BudgetExceeded,
    StoreUnavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProceduralLearningSdkErrorDisposition {
    ContractRejected,
    RegistryRejected,
    AuthorityRejected,
    ExpectedStateConflict,
    RepairRequired,
    CapacityRejected,
    StoreCommitRejected,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProceduralLearningSdkError {
    pub operation: ProceduralLearningSdkOperation,
    pub key: ProceduralLearningErrorKeyV1,
    pub disposition: ProceduralLearningSdkErrorDisposition,
}

impl std::fmt::Display for ProceduralLearningSdkError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "procedural learning {:?} failed: {:?} ({:?})",
            self.operation, self.key, self.disposition
        )
    }
}

impl std::error::Error for ProceduralLearningSdkError {}

impl ProceduralLearningSdkError {
    /// The procedural public boundary retains classifications, never arbitrary
    /// owner error text, physical locators, or a private source error chain.
    #[cfg_attr(feature = "target-esp", allow(dead_code))]
    pub(crate) fn from_owner_error(
        operation: ProceduralLearningSdkOperation,
        error: &bm_core::Error,
    ) -> Self {
        use bm_core::Error;
        use ProceduralLearningErrorKeyV1 as Key;
        use ProceduralLearningSdkErrorDisposition as Disposition;
        let classify_nested = |source: &(dyn std::error::Error + Send + Sync + 'static)| {
            if let Some(typed) = source.downcast_ref::<Self>() {
                return Some(Self {
                    operation,
                    ..typed.clone()
                });
            }
            if let Some(nested) = source.downcast_ref::<Error>() {
                return Some(Self::from_owner_error(operation, nested));
            }
            if source.is::<bm_core::RuntimeBudgetReadmissionRequired>() {
                return Some(Self {
                    operation,
                    key: Key::StoreUnavailable,
                    disposition: Disposition::StoreCommitRejected,
                });
            }
            if source.is::<serde_json::Error>() {
                return Some(Self {
                    operation,
                    key: Key::RepairRequired,
                    disposition: Disposition::RepairRequired,
                });
            }
            source.downcast_ref::<std::io::Error>().map(|io| Self {
                operation,
                key: if io.kind() == std::io::ErrorKind::InvalidData {
                    Key::RepairRequired
                } else {
                    Key::StoreUnavailable
                },
                disposition: if io.kind() == std::io::ErrorKind::InvalidData {
                    Disposition::RepairRequired
                } else {
                    Disposition::StoreCommitRejected
                },
            })
        };
        let (key, disposition) = match error {
            error if error.stage() == crate::store_internal::error::STORE_MEDIUM_CAPACITY_STAGE => {
                (Key::BudgetExceeded, Disposition::CapacityRejected)
            }
            Error::Other { source, .. } => {
                if let Some(typed) = classify_nested(source.as_ref()) {
                    return typed;
                }
                (Key::RepairRequired, Disposition::RepairRequired)
            }
            Error::Storage { source, .. } | Error::Nvs { source, .. } => {
                if let Some(typed) = source
                    .as_ref()
                    .and_then(|source| classify_nested(source.as_ref()))
                {
                    return typed;
                }
                (Key::StoreUnavailable, Disposition::StoreCommitRejected)
            }
            Error::Io { source, .. } if source.kind() == std::io::ErrorKind::InvalidData => {
                (Key::RepairRequired, Disposition::RepairRequired)
            }
            Error::Io { .. } | Error::Esp { .. } | Error::Http { .. } => {
                (Key::StoreUnavailable, Disposition::StoreCommitRejected)
            }
            Error::Conflict {
                stage: "procedural_producer_authority",
                ..
            } => (Key::ProducerAuthorityDenied, Disposition::AuthorityRejected),
            Error::Conflict { stage, .. }
                if matches!(
                    *stage,
                    "procedural_feedback_evidence"
                        | "procedural_feedback_completion"
                        | "procedural_feedback_store_closure"
                        | "agent_tool_experience_store_closure"
                ) =>
            {
                (Key::RepairRequired, Disposition::RepairRequired)
            }
            Error::Conflict { .. } => (Key::EvidenceConflict, Disposition::ExpectedStateConflict),
            Error::Config {
                stage: "procedural_feedback_registry_unavailable",
                ..
            }
            | Error::CapabilityUnavailable { .. } => {
                (Key::CapabilityUnavailable, Disposition::RegistryRejected)
            }
            Error::Config {
                stage: "store_transaction_busy",
                ..
            } => (Key::StoreUnavailable, Disposition::StoreCommitRejected),
            Error::Config { stage, .. }
                if matches!(
                    *stage,
                    "store_budget_exceeded"
                        | "store_consistent_read_budget_exceeded"
                        | "memory_write_transaction_budget"
                        | "agent_tool_experience_store_budget"
                        | "procedural_feedback_store_budget"
                ) =>
            {
                (Key::BudgetExceeded, Disposition::CapacityRejected)
            }
            Error::Config { .. }
            | Error::MalformedModelOutput { .. }
            | Error::InvalidInput { .. }
            | Error::NotFound { .. } => (Key::RepairRequired, Disposition::RepairRequired),
        };
        Self {
            operation,
            key,
            disposition,
        }
    }

    #[cfg_attr(feature = "target-esp", allow(dead_code))]
    pub(crate) fn into_core_error(self) -> bm_core::Error {
        bm_core::Error::Other {
            stage: "post_turn_learning_evidence",
            source: Box::new(self),
        }
    }
}

pub type ProceduralLearningSdkResult<T> = std::result::Result<T, ProceduralLearningSdkError>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelationshipSourceSdkOperation {
    Control,
    Read,
    Project,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelationshipSourceSdkError {
    pub operation: RelationshipSourceSdkOperation,
    pub key: RelationshipSourceControlErrorKeyV1,
    pub disposition: SoulGovernanceSdkErrorDisposition,
}

impl std::fmt::Display for RelationshipSourceSdkError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "relationship source {:?} failed: {:?} ({:?})",
            self.operation, self.key, self.disposition
        )
    }
}

impl std::error::Error for RelationshipSourceSdkError {}

pub type RelationshipSourceSdkResult<T> = std::result::Result<T, RelationshipSourceSdkError>;

/// Safe public relationship-root read. Clause bodies and contribution evidence
/// remain inside the verified Store read used by runtime projection.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelationshipSourceReadReportV1 {
    pub memory_space_id: String,
    pub relationship_id: String,
    pub mounted_subject_id: String,
    pub counterparty_subject_ids: Vec<String>,
    pub selected_revision: u64,
    pub selected_state: RelationshipSourceStateV1,
    pub selected_source_digest: String,
    pub current_revision: u64,
    pub current_state: Option<RelationshipSourceStateV1>,
    pub current_source_digest: String,
    pub current_manifest_digest: String,
    pub immutable_read_state_digest: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubjectSoulGovernedDisclosureRequestV1 {
    pub target_subject_id: String,
    pub relationship_id: String,
    pub selector: SubjectSoulReadSelectorV1,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubjectSoulGovernedDisclosureDispositionV1 {
    Refused,
    GovernedSummary,
    Rewritten,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubjectSoulGovernedDisclosureReportV1 {
    pub disposition: SubjectSoulGovernedDisclosureDispositionV1,
    pub disclosure_ceiling: RelationshipDisclosureCeilingV1,
    pub governed_text: Option<String>,
    pub soul_material_digest: Option<String>,
    pub relationship_source_digest: Option<String>,
    pub immutable_read_state_digest: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryGovernancePolicyMutationReport {
    pub accepted: bool,
    pub dry_run: bool,
    pub operation: &'static str,
    pub policy_id: Option<String>,
    pub affected_future_writes: String,
    pub policy_decision: MemoryLongTermControlDecision,
    pub lifecycle_report: RuntimeLifecycleReport,
    pub audit_event_id: Option<String>,
    pub reason: String,
    pub core_report: CoreMemoryGovernancePolicyMutationReport,
}
