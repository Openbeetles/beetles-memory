//! Pure contracts. The SDK resolves trusted inputs and issues the actual one-effect permit.
mod identity;
mod instance;
pub use identity::*;

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DenyReason {
    InvalidIdentity,
    StaleAuthority,
    MissingDependency,
    Revoked,
    Expired,
    ClockUnavailable,
    NoIntersection,
    WouldExpand,
    TargetDenied,
    CapabilityUnavailable,
    BudgetExceeded,
    ApprovalRequired,
    InvalidTransition,
    InvalidContract,
}

impl core::fmt::Display for DenyReason {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for DenyReason {}

type Decision<T> = Result<T, DenyReason>;

fn canonical(id: &str) -> bool {
    !id.is_empty() && id.trim() == id && !id.chars().any(char::is_control)
}

fn require(condition: bool, reason: DenyReason) -> Decision<()> {
    condition.then_some(()).ok_or(reason)
}
mod audience;
mod decision;
mod derivation;
mod publication;
pub use audience::*;
pub use decision::*;
pub use derivation::*;
pub use publication::*;

mod visibility;
pub use visibility::*;

mod root;
pub use root::SubjectAuthorityRoot;
