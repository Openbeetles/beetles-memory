use super::{
    canonical, identity::is_digest, require, AccessEnvelope, Branch, Compartment, ControllerRef,
    Decision, DenyReason, Dependency, Effect, Expiry, Operation, Participation, Purpose, Recipient,
    RuleSet, SubjectRef,
};
use crate::{feature_gate::ProfileId, memory::SubjectLifecycleState};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadStamp {
    pub store_incarnation: u64,
    pub space_id: String,
    pub authority_revision: u64,
    pub authority_digest: String,
}

impl ReadStamp {
    pub fn validate(&self) -> Decision<()> {
        require(
            self.store_incarnation != 0
                && self.authority_revision != 0
                && canonical(&self.space_id)
                && is_digest(&self.authority_digest),
            DenyReason::InvalidContract,
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LearningControls {
    pub learn_facts: bool,
    pub learn_procedures: bool,
    pub grow_persona: bool,
    pub run_idle: bool,
}

impl LearningControls {
    /// Participation only. The current profile, capability and privacy gates still apply.
    pub const STANDARD: Self = Self {
        learn_facts: true,
        learn_procedures: true,
        grow_persona: true,
        run_idle: true,
    };
    pub const DISABLED: Self = Self {
        learn_facts: false,
        learn_procedures: false,
        grow_persona: false,
        run_idle: false,
    };

    /// Delayed work cannot gain permissions by outliving a policy change.
    pub fn intersect(self, current: Self) -> Self {
        Self {
            learn_facts: self.learn_facts && current.learn_facts,
            learn_procedures: self.learn_procedures && current.learn_procedures,
            grow_persona: self.grow_persona && current.grow_persona,
            run_idle: self.run_idle && current.run_idle,
        }
    }

    pub fn idle_growth_block(self) -> Option<&'static str> {
        if !self.run_idle {
            Some("subject_idle_disabled")
        } else if !self.grow_persona {
            Some("subject_growth_disabled")
        } else {
            None
        }
    }

    pub fn check(current: Option<Self>, effect: &Effect) -> Decision<()> {
        let learning = match effect.purpose {
            Purpose::LearnFacts => current.is_some_and(|c| c.learn_facts),
            Purpose::LearnProcedures => current.is_some_and(|c| c.learn_procedures),
            Purpose::GrowPersona => current.is_some_and(|c| c.grow_persona),
            _ => true,
        };
        let idle = effect.idle || effect.operation == Operation::RunIdle;
        require(
            learning
                && (!idle || current.is_some_and(|c| c.run_idle))
                && (effect.operation != Operation::GrowPersona
                    || current.is_some_and(|c| c.grow_persona)),
            DenyReason::CapabilityUnavailable,
        )
    }
}

/// An exact authenticated binding supplied by the SDK. This is not a bearer token.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Binding {
    pub principal: String,
    pub credential_revision: u64,
    pub actor_ref: SubjectRef,
    pub mounted_ref: SubjectRef,
    pub participation: Participation,
    pub delegation_ref: Option<String>,
    pub profile: ProfileId,
}

impl Binding {
    fn validate(&self, space: &str) -> Decision<()> {
        self.actor_ref.in_space(space)?;
        self.mounted_ref.in_space(space)?;
        require(
            canonical(&self.principal)
                && self.credential_revision != 0
                && self.delegation_ref.as_deref().is_none_or(canonical)
                && (self.actor_ref == self.mounted_ref || self.delegation_ref.is_some()),
            DenyReason::InvalidIdentity,
        )?;
        match &self.participation {
            Participation::SelfOnly => require(
                self.actor_ref == self.mounted_ref,
                DenyReason::InvalidIdentity,
            ),
            Participation::Scoped(scope) => {
                scope.validate(&self.mounted_ref)?;
                let matches = match scope {
                    Compartment::Account(actor) | Compartment::Personal(actor) => {
                        actor == &self.actor_ref
                    }
                    Compartment::Conversation { participant, .. } => participant == &self.actor_ref,
                    Compartment::Relationship(edge) => {
                        (edge.from == self.actor_ref && edge.to == self.mounted_ref)
                            || (edge.to == self.actor_ref && edge.from == self.mounted_ref)
                    }
                };
                require(matches, DenyReason::InvalidIdentity)
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequestContext {
    pub binding: Binding,
    pub effect: Effect,
    pub stamp: ReadStamp,
}

/// A coherent Store view. `effective_grants` has already been narrowed by
/// profile, configuration, delegation, policy, and the live relationship.
pub struct AuthoritySnapshot<'a> {
    pub stamp: &'a ReadStamp,
    pub binding: &'a Binding,
    pub actor_state: SubjectLifecycleState,
    pub mounted_state: SubjectLifecycleState,
    pub effective_grants: &'a RuleSet,
    pub controls: Option<LearningControls>,
    pub dependencies: &'a BTreeSet<Dependency>,
    pub controllers: &'a BTreeSet<ControllerRef>,
    pub now: Option<u64>,
    pub limits: Limits,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub branches: usize,
    pub dependencies: usize,
}

impl AuthoritySnapshot<'_> {
    pub fn check_request(&self, request: &RequestContext) -> Decision<Branch> {
        self.stamp.validate()?;
        require(
            &request.stamp == self.stamp && &request.binding == self.binding,
            DenyReason::StaleAuthority,
        )?;
        let space = &self.stamp.space_id;
        self.binding.validate(space)?;
        let active = |state| match state {
            SubjectLifecycleState::Active => true,
            SubjectLifecycleState::Migrating => {
                request.effect.purpose == Purpose::Migration
                    && matches!(
                        request.effect.operation,
                        Operation::Restore | Operation::Export
                    )
                    && matches!(
                        request.effect.destination,
                        super::Destination::ControlledBackup(_)
                    )
            }
            SubjectLifecycleState::Suspended | SubjectLifecycleState::Retired => false,
        };
        require(
            active(self.actor_state) && active(self.mounted_state),
            DenyReason::Revoked,
        )?;
        LearningControls::check(self.controls, &request.effect)?;
        let branch = Branch {
            recipient: Recipient::Instance(self.binding.mounted_ref.clone()),
            participation: self.binding.participation.clone(),
            effect: request.effect.clone(),
        };
        branch.validate(space)?;
        self.effective_grants
            .validate(space, self.limits.branches)?;
        self.effective_grants
            .expiry(&branch)
            .ok_or(DenyReason::TargetDenied)?
            .check(self.now)?;
        Ok(branch)
    }

    pub(super) fn check_dependencies(&self, envelope: &AccessEnvelope) -> Decision<()> {
        envelope.validate(self.limits)?;
        require(
            envelope.space_id == self.stamp.space_id,
            DenyReason::InvalidIdentity,
        )?;
        require(
            envelope.controllers.is_subset(self.controllers)
                && envelope.dependencies.is_subset(self.dependencies),
            DenyReason::Revoked,
        )
    }

    pub fn consume(&self, request: &RequestContext, envelope: &AccessEnvelope) -> Decision<()> {
        let branch = self.check_request(request)?;
        self.check_input(&branch, envelope)
    }

    pub(super) fn check_input(&self, branch: &Branch, envelope: &AccessEnvelope) -> Decision<()> {
        self.check_dependencies(envelope)?;
        envelope.check_effect(&branch.effect)?;
        envelope
            .rules
            .expiry(branch)
            .ok_or(DenyReason::TargetDenied)?
            .check(self.now)
    }
}
