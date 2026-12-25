//! Store maintenance capabilities. The caller supplies a synchronous, authenticated
//! authority lease, not an untrusted governor ID from a transport request.
use crate::Result;
use bm_core::memory::{
    authorization::{ReadStamp, SubjectRef},
    HumanSoulLifecycleConfirmationV1, MemoryMutationReceipt, SubjectRelationshipEdge,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize, Eq, PartialEq)]
pub enum RetiredSubjectTarget {
    Incarnation(SubjectRef),
    AllRetiredIncarnations {
        space_id: String,
        subject_id: String,
        expected_retired_through: u64,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetiredSubjectResidueInspectRequest {
    pub target: RetiredSubjectTarget,
    pub planes: ResidueSelection,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetiredSubjectResidueEraseRequest {
    pub inspection: RetiredSubjectResidueInspectRequest,
    pub operation_id: String,
    pub expected_set_digest: String,
    pub result_incarnation: u64,
    pub expected_authority: ReadStamp,
    pub human_confirmation: Option<HumanSoulLifecycleConfirmationV1>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RetiredSubjectResidueReport {
    /// Only selected planes have measured counts.
    pub planes: ResidueSelection,
    pub counts: ResidueCounts,
    pub authority: ReadStamp,
    pub set_digest: String,
    pub result_incarnation: u64,
    pub blocked_multiple_soul_owners: bool,
}

pub use bm_core::memory::{ResidueCounts, ResidueSelection};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ResiduePlane {
    Evidence,
    RuntimeSkills,
    ContinuityCapsules,
    WorkingContinuity,
    Soul,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ResidueEligibility {
    Eligible,
    BlockedMultipleSoulOwners,
    NotSelected,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ResiduePlaneInspection {
    pub eligibility: ResidueEligibility,
    pub count: Option<u64>,
}

impl RetiredSubjectResidueReport {
    /// An unselected plane has no observation. A transaction-wide blocker
    /// applies even to selected planes that would be eligible in isolation.
    pub fn plane(&self, plane: ResiduePlane) -> ResiduePlaneInspection {
        let (selected, count) = match plane {
            ResiduePlane::Evidence => (self.planes.evidence, self.counts.evidence),
            ResiduePlane::RuntimeSkills => (self.planes.runtime_skills, self.counts.runtime_skills),
            ResiduePlane::ContinuityCapsules => (
                self.planes.continuity_capsules,
                self.counts.continuity_capsules,
            ),
            ResiduePlane::WorkingContinuity => (
                self.planes.working_continuity,
                self.counts.working_continuity,
            ),
            ResiduePlane::Soul => (self.planes.soul, self.counts.souls),
        };
        let eligibility = if !selected {
            ResidueEligibility::NotSelected
        } else if self.blocked_multiple_soul_owners {
            ResidueEligibility::BlockedMultipleSoulOwners
        } else {
            ResidueEligibility::Eligible
        };
        ResiduePlaneInspection {
            eligibility,
            count: selected.then_some(count),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SubjectErasureReport {
    /// Unselected planes are outside this receipt.
    pub planes: ResidueSelection,
    pub erased_counts: ResidueCounts,
    pub remaining_counts: ResidueCounts,
    pub replayed: bool,
    pub receipt: MemoryMutationReceipt,
}

/// The authenticated decision must be for this particular action. A grant
/// for one incarnation, an inspection or an earlier confirmation is not
/// transferable, even when the same graph edges are still current.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RetirementApproval {
    Inspect(RetiredSubjectResidueInspectRequest),
    Erase(Box<RetiredSubjectResidueEraseRequest>),
}

/// A verified, current relationship to the exact retired instance. Returned
/// edges are checked against both typed endpoints by the SDK.
#[derive(Clone)]
pub struct RetirementGrant {
    pub approval: RetirementApproval,
    pub governs: SubjectRelationshipEdge,
    pub human_relationship: Option<SubjectRelationshipEdge>,
    pub revision: u64,
}

/// Implement only in the trusted host. Pin the grant until this call returns.
/// Validate the authenticated actor, action, complete selection, and (on delete)
/// the external human proof. Do not accept self-asserted relationship data.
pub trait RetirementAuthority {
    fn authorize(
        &mut self,
        actor: &SubjectRef,
        target: &SubjectRef,
        inspection: &RetiredSubjectResidueInspectRequest,
        erase: Option<&RetiredSubjectResidueEraseRequest>,
    ) -> Result<RetirementGrant>;

    /// Recheck the pinned, authenticated policy at the writer fence. This
    /// callback must not reenter the Store or prompt for a second confirmation.
    fn validate_current(
        &mut self,
        actor: &SubjectRef,
        target: &SubjectRef,
        revision: u64,
    ) -> Result<()>;
}

#[cfg(feature = "target-esp")]
mod compact {
    use super::*;
    use crate::{MemoryRuntime, MemoryStoreHandle};
    use bm_core::skills::RuntimeSkillOwnerLocator;
    fn unsupported<T>(runtime: &MemoryRuntime) -> Result<T> {
        Err(runtime.reject_unsupported_on_esp(
            "subject_erasure",
            "subject_erasure",
            "subject_erasure",
        ))
    }
    impl MemoryStoreHandle {
        pub fn inspect_retired_subject_residue(
            &self,
            runtime: &MemoryRuntime,
            _: &mut dyn RetirementAuthority,
            _: RetiredSubjectResidueInspectRequest,
        ) -> Result<RetiredSubjectResidueReport> {
            unsupported(runtime)
        }
        pub fn erase_retired_subject_residue(
            &self,
            runtime: &MemoryRuntime,
            _: &mut dyn RetirementAuthority,
            _: RetiredSubjectResidueEraseRequest,
        ) -> Result<SubjectErasureReport> {
            unsupported(runtime)
        }
    }
    impl MemoryRuntime {
        pub fn erase_retired_runtime_skill(
            &self,
            _: &RuntimeSkillOwnerLocator,
            _: &str,
        ) -> Result<SubjectErasureReport> {
            unsupported(self)
        }
        pub fn continuity_capsule_set_digest(&self) -> Result<String> {
            unsupported(self)
        }
        pub fn erase_continuity_capsules(&self, _: &str, _: &str) -> Result<SubjectErasureReport> {
            unsupported(self)
        }
    }
}
