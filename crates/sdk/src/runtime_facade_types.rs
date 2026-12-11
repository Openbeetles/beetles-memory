//! Shared public SDK facade types and authority helpers used by both the
//! full runtime and the `target-esp` compact runtime.

use std::cell::RefCell;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use bm_core::budget::{RuntimeBudgetAuthority, RuntimeBudgetReport};
use bm_core::feature_gate::ProfileId;
use bm_core::memory::{
    default_memory_space_id, validate_write_candidate_identities, MemoryCandidateContent,
    MemoryCandidateTarget, SubjectSoulLifecycleErrorKey,
};
use bm_core::{Error, Result};

use crate::ops::{
    MemoryWriteRequest, ProceduralLearningErrorKeyV1, ProceduralLearningSdkError,
    ProceduralLearningSdkErrorDisposition, ProceduralLearningSdkOperation,
    SoulGovernanceSdkErrorDisposition,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryIdentity {
    pub agent_id: String,
    pub owner_id: String,
}

impl MemoryIdentity {
    pub fn new(agent_id: impl Into<String>, owner_id: impl Into<String>) -> Result<Self> {
        let agent_id = agent_id.into();
        let owner_id = owner_id.into();
        if agent_id.trim().is_empty() {
            return Err(Error::config(
                "memory_identity",
                "agent_id must not be empty",
            ));
        }
        if owner_id.trim().is_empty() {
            return Err(Error::config(
                "memory_identity",
                "owner_id must not be empty",
            ));
        }
        Ok(Self { agent_id, owner_id })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryScope {
    pub channel: String,
    pub chat_id: String,
    pub conversation_id: Option<String>,
}

impl MemoryScope {
    pub fn new(channel: impl Into<String>, chat_id: impl Into<String>) -> Result<Self> {
        let channel = channel.into();
        let chat_id = chat_id.into();
        if channel.trim().is_empty() {
            return Err(Error::config("memory_scope", "channel must not be empty"));
        }
        if chat_id.trim().is_empty() {
            return Err(Error::config("memory_scope", "chat_id must not be empty"));
        }
        Ok(Self {
            channel,
            chat_id,
            conversation_id: None,
        })
    }

    pub fn with_conversation_id(mut self, conversation_id: impl Into<String>) -> Result<Self> {
        let conversation_id = conversation_id.into();
        if conversation_id.trim().is_empty() {
            return Err(Error::config(
                "memory_scope",
                "conversation_id must not be empty",
            ));
        }
        self.conversation_id = Some(conversation_id.trim().to_string());
        Ok(self)
    }

    pub fn conversation_id_or_chat_id(&self) -> &str {
        self.conversation_id.as_deref().unwrap_or(&self.chat_id)
    }
}

thread_local! {
    static ACTIVE_RUNTIME_BUDGET_LEASES: RefCell<Vec<ActiveRuntimeBudgetLease>> = const {
        RefCell::new(Vec::new())
    };
}

/// A request-scoped runtime budget admission issued by one runtime authority.
///
/// Its fields are private so request owners may carry it, but cannot forge or rewrite it.
pub struct RuntimeBudgetLease {
    inner: Arc<RuntimeBudgetLeaseInner>,
}

struct RuntimeBudgetLeaseInner {
    authority: Arc<RuntimeBudgetAuthority>,
    report: Arc<RuntimeBudgetReport>,
    state: AtomicU8,
}

const RUNTIME_BUDGET_LEASE_ISSUED: u8 = 0;
const RUNTIME_BUDGET_LEASE_ACTIVE: u8 = 1;
const RUNTIME_BUDGET_LEASE_CONSUMED: u8 = 2;

struct ActiveRuntimeBudgetLease {
    inner: Arc<RuntimeBudgetLeaseInner>,
}

impl RuntimeBudgetLease {
    pub fn report(&self) -> &RuntimeBudgetReport {
        &self.inner.report
    }

    pub fn report_id(&self) -> &str {
        &self.inner.report.report_id
    }

    pub(crate) fn issue(authority: Arc<RuntimeBudgetAuthority>) -> Result<Self> {
        if let Some(inner) = ACTIVE_RUNTIME_BUDGET_LEASES.with(|leases| {
            leases
                .borrow()
                .iter()
                .rev()
                .find(|frame| Arc::ptr_eq(&frame.inner.authority, &authority))
                .map(|frame| Arc::clone(&frame.inner))
        }) {
            return Ok(Self { inner });
        }
        let now_secs = current_resource_unix_secs();
        let report = authority.current_report_shared(now_secs);
        if report.resource_snapshot.stale || report.resource_snapshot.is_expired(now_secs) {
            return Err(Error::config(
                "runtime_budget_lease",
                "runtime_budget_authority_returned_non_fresh_report",
            ));
        }
        Ok(Self {
            inner: Arc::new(RuntimeBudgetLeaseInner {
                authority,
                report,
                state: AtomicU8::new(RUNTIME_BUDGET_LEASE_ISSUED),
            }),
        })
    }

    pub(crate) fn active_report(
        authority: &Arc<RuntimeBudgetAuthority>,
    ) -> Option<RuntimeBudgetReport> {
        Self::active_report_shared(authority).map(|report| (*report).clone())
    }

    pub(crate) fn active_report_shared(
        authority: &Arc<RuntimeBudgetAuthority>,
    ) -> Option<Arc<RuntimeBudgetReport>> {
        ACTIVE_RUNTIME_BUDGET_LEASES.with(|active| {
            active
                .borrow()
                .iter()
                .rev()
                .find(|frame| Arc::ptr_eq(&frame.inner.authority, authority))
                .map(|frame| Arc::clone(&frame.inner.report))
        })
    }

    #[inline(never)]
    pub(crate) fn enter_scope(
        &self,
        authority: &Arc<RuntimeBudgetAuthority>,
    ) -> Result<Option<RuntimeBudgetLeaseScope>> {
        if !Arc::ptr_eq(&self.inner.authority, authority) {
            return Err(Error::config(
                "runtime_budget_lease",
                "runtime_budget_lease_authority_mismatch",
            ));
        }
        let now_secs = current_resource_unix_secs();
        self.inner.report.validate_for_admission(now_secs)?;
        let active_identity = ACTIVE_RUNTIME_BUDGET_LEASES.with(|active| {
            active
                .borrow()
                .iter()
                .rev()
                .find(|frame| Arc::ptr_eq(&frame.inner.authority, &self.inner.authority))
                .map(|frame| Arc::ptr_eq(&frame.inner, &self.inner))
        });
        match active_identity {
            Some(true) => return Ok(None),
            Some(false) => {
                return Err(Error::config(
                    "runtime_budget_lease",
                    "nested_runtime_budget_lease_identity_conflict",
                ));
            }
            None => {}
        }
        self.inner
            .state
            .compare_exchange(
                RUNTIME_BUDGET_LEASE_ISSUED,
                RUNTIME_BUDGET_LEASE_ACTIVE,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .map_err(|state| {
                let reason = if state == RUNTIME_BUDGET_LEASE_CONSUMED {
                    "runtime_budget_lease_already_consumed"
                } else {
                    "runtime_budget_lease_already_active"
                };
                Error::config("runtime_budget_lease", reason)
            })?;
        ACTIVE_RUNTIME_BUDGET_LEASES.with(|active| {
            active.borrow_mut().push(ActiveRuntimeBudgetLease {
                inner: Arc::clone(&self.inner),
            })
        });
        Ok(Some(RuntimeBudgetLeaseScope {
            inner: Arc::clone(&self.inner),
        }))
    }

    pub(crate) fn execute<T>(
        &self,
        authority: &Arc<RuntimeBudgetAuthority>,
        operation: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        let _scope = self.enter_scope(authority)?;
        operation()
    }
}

impl std::fmt::Debug for RuntimeBudgetLease {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RuntimeBudgetLease")
            .field("report_id", &self.inner.report.report_id)
            .field("profile", &self.inner.report.profile)
            .finish_non_exhaustive()
    }
}

pub(crate) struct RuntimeBudgetLeaseScope {
    inner: Arc<RuntimeBudgetLeaseInner>,
}

impl Drop for RuntimeBudgetLeaseScope {
    fn drop(&mut self) {
        ACTIVE_RUNTIME_BUDGET_LEASES.with(|active| {
            let popped = active.borrow_mut().pop();
            debug_assert!(popped
                .as_ref()
                .is_some_and(|frame| Arc::ptr_eq(&frame.inner, &self.inner)));
        });
        self.inner
            .state
            .store(RUNTIME_BUDGET_LEASE_CONSUMED, Ordering::Release);
    }
}

pub trait MemoryClock: Send + Sync {
    fn now_secs(&self) -> u64;
}

pub struct SystemMemoryClock;

impl MemoryClock for SystemMemoryClock {
    fn now_secs(&self) -> u64 {
        current_resource_unix_secs()
    }
}

pub trait MemoryAuditSink: Send + Sync {
    fn record(&self, event: MemoryAuditEvent);
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryAuditEvent {
    pub operation: String,
    pub profile: ProfileId,
    pub identity: MemoryIdentity,
    pub scope: MemoryScope,
    pub memory_space_id: String,
    pub subject_id: String,
    pub conversation_id: Option<String>,
    pub allowed: bool,
    pub reason: String,
}

impl MemoryAuditEvent {
    pub fn for_runtime_operation(
        operation: impl Into<String>,
        profile: ProfileId,
        identity: MemoryIdentity,
        scope: MemoryScope,
        subject_id: impl Into<String>,
        allowed: bool,
        reason: impl Into<String>,
    ) -> Self {
        let memory_space_id = default_memory_space_id(&identity.owner_id);
        Self::for_scoped_runtime_operation(
            operation,
            profile,
            identity,
            scope,
            memory_space_id,
            subject_id,
            allowed,
            reason,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn for_scoped_runtime_operation(
        operation: impl Into<String>,
        profile: ProfileId,
        identity: MemoryIdentity,
        scope: MemoryScope,
        memory_space_id: impl Into<String>,
        subject_id: impl Into<String>,
        allowed: bool,
        reason: impl Into<String>,
    ) -> Self {
        let memory_space_id = memory_space_id.into();
        let subject_id = subject_id.into();
        let conversation_id = Some(scope.conversation_id_or_chat_id().to_string());
        Self {
            operation: operation.into(),
            profile,
            identity,
            scope,
            memory_space_id,
            subject_id,
            conversation_id,
            allowed,
            reason: reason.into(),
        }
    }
}

pub struct NoopMemoryAuditSink;

impl MemoryAuditSink for NoopMemoryAuditSink {
    fn record(&self, _event: MemoryAuditEvent) {}
}

pub(crate) fn current_resource_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

pub(crate) fn validate_public_memory_write_authority(request: &MemoryWriteRequest) -> Result<()> {
    if let MemoryWriteRequest::Candidates { candidates } = request {
        validate_write_candidate_identities(candidates)?;
    }
    let asserts_governance = match request {
        MemoryWriteRequest::Candidates { candidates } => candidates.iter().any(|candidate| {
            matches!(
                candidate.target,
                MemoryCandidateTarget::ProceduralMemory { .. }
            ) || candidate.governed_target().is_some_and(|target| {
                matches!(target, MemoryCandidateTarget::ProceduralMemory { .. })
            }) || matches!(
                candidate.content,
                MemoryCandidateContent::RuntimeSkill { .. }
            )
        }),
        MemoryWriteRequest::LongTermExtraction { extraction } => {
            !extraction.skill_writes.is_empty()
        }
        MemoryWriteRequest::GovernedEvidenceDocuments { .. } => false,
    };
    if asserts_governance {
        return Err(Error::Other {
            stage: "public_memory_write_authority",
            source: Box::new(ProceduralLearningSdkError {
                operation: ProceduralLearningSdkOperation::WriteIntent,
                key: ProceduralLearningErrorKeyV1::TransitionRequiresGovernance,
                disposition: ProceduralLearningSdkErrorDisposition::AuthorityRejected,
            }),
        });
    }
    Ok(())
}

pub(crate) fn subject_soul_error_disposition(
    key: SubjectSoulLifecycleErrorKey,
) -> SoulGovernanceSdkErrorDisposition {
    use SoulGovernanceSdkErrorDisposition as D;
    use SubjectSoulLifecycleErrorKey as K;
    match key {
        K::TargetNotMounted | K::SubjectNotFound | K::TargetMustBeActiveAgentPersona => {
            D::RegistryRejected
        }
        K::AuthorityDenied | K::SourceReviewRequired | K::RevisionSourceWithdrawn => {
            D::AuthorityRejected
        }
        K::GenerationConflict | K::AlreadyInitialized | K::Archived | K::Deleted => {
            D::ExpectedStateConflict
        }
        K::OperationConflict => D::OperationConflict,
        K::CapacityExceeded => D::CapacityRejected,
        K::RepairRequired => D::RepairRequired,
        K::InvalidFoundingCharter => D::ContractRejected,
    }
}
