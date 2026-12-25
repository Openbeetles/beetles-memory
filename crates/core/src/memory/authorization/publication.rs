use super::{
    canonical, require, AccessEnvelope, Audience, AuthoritySnapshot, Binding, Decision, DenyReason,
    Dependency, Effect, Expiry, Operation, ReadStamp, RequestContext, Restriction, RuleSet,
    SourceInput, SubjectRef, VersionRef,
};
use crate::compact_runtime::digest::digest_json_parts_hex;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PublicationState {
    Proposed,
    Approved,
    Published,
    Restricted,
    Rejected,
    Cancelled,
    Revoked,
    Expired,
}

/// Immutable inputs to one approval round. The SDK verifies the material's
/// digest and obtains the exact ordered source set from its own execution trace.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShareProposal {
    pub stream_id: String,
    pub output: VersionRef,
    pub target: AccessEnvelope,
    pub expires: Expiry,
    pub reason: String,
    pub operation_id: String,
    pub expected_stamp: ReadStamp,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Approval {
    binding: Binding,
    effect: Effect,
}

/// In-process transition state, never decoded from an adapter's claimed approvals.
/// The SDK persists the events with the authority root and revalidates them.
pub struct Publication {
    proposal: ShareProposal,
    digest: String,
    state: PublicationState,
    approvals: BTreeMap<SubjectRef, Approval>,
    generation: u64,
}

impl Publication {
    pub fn propose(
        view: &AuthoritySnapshot<'_>,
        request: &RequestContext,
        proposal: ShareProposal,
        inputs: &[SourceInput<'_>],
    ) -> Decision<Self> {
        Self::propose_checked(view, request, proposal, inputs, |_, input| {
            view.consume(request, input.envelope)
        })
    }

    /// A private source is submitted under its own authority. An initiator
    /// cannot use a combined proposal to read the other participants' inputs.
    #[inline(never)]
    pub fn propose_joint(
        views: &[AuthoritySnapshot<'_>],
        requests: &[RequestContext],
        proposal: ShareProposal,
        inputs: &[SourceInput<'_>],
    ) -> Decision<Self> {
        require(
            !inputs.is_empty() && inputs.len() == views.len() && inputs.len() == requests.len(),
            DenyReason::MissingDependency,
        )?;
        let root = &views[0];
        Self::propose_checked(root, &requests[0], proposal, inputs, |index, input| {
            let view = &views[index];
            let request = &requests[index];
            require(
                view.stamp == root.stamp
                    && view.now == root.now
                    && view.limits == root.limits
                    && request.effect == requests[0].effect,
                DenyReason::StaleAuthority,
            )?;
            view.consume(request, input.envelope)
        })
    }

    fn propose_checked(
        view: &AuthoritySnapshot<'_>,
        request: &RequestContext,
        mut proposal: ShareProposal,
        inputs: &[SourceInput<'_>],
        consume: impl Fn(usize, &SourceInput<'_>) -> Decision<()>,
    ) -> Decision<Self> {
        require(
            request.effect.operation == Operation::Share,
            DenyReason::TargetDenied,
        )?;
        view.check_request(request)?;
        require(
            &proposal.expected_stamp == view.stamp,
            DenyReason::StaleAuthority,
        )?;
        proposal.output.validate()?;
        require(
            canonical(&proposal.stream_id)
                && canonical(&proposal.operation_id)
                && canonical(&proposal.reason)
                && proposal.output.space_id == view.stamp.space_id
                && proposal.target.space_id == view.stamp.space_id,
            DenyReason::InvalidContract,
        )?;
        proposal.expires.check(view.now)?;
        let target = &mut proposal.target;
        require(
            target.controllers.is_empty() && target.dependencies.is_empty(),
            DenyReason::InvalidContract,
        )?;
        let id = grant_id(&target.audience)?.to_string();
        require(
            !view
                .dependencies
                .iter()
                .any(|d| matches!(d,Dependency::Grant{id:live,..} if live==&id)),
            DenyReason::StaleAuthority,
        )?;
        require(
            inputs.len() <= view.limits.dependencies,
            DenyReason::BudgetExceeded,
        )?;
        target
            .rules
            .validate(&target.space_id, view.limits.branches)?;
        for (index, input) in inputs.iter().enumerate() {
            consume(index, input)?;
            require(
                input.source.version != proposal.output,
                DenyReason::InvalidContract,
            )?;
            // Only the recipient and participation predicate may be replaced.
            for rule in target.rules.rules() {
                require(
                    input.envelope.rules.rules().iter().any(|prior| {
                        prior.branch.effect == rule.branch.effect && prior.expires >= rule.expires
                    }),
                    DenyReason::WouldExpand,
                )?;
            }
        }
        view.collect_sources(inputs, target)?;
        target
            .dependencies
            .insert(Dependency::Grant { id, generation: 1 });
        target.restrictions.insert(Restriction::NoPublication);
        target.validate(view.limits)?;
        for rule in target.rules.rules() {
            rule.expires.check(view.now)?;
            require(rule.expires <= proposal.expires, DenyReason::WouldExpand)?;
            target.check_effect(&rule.branch.effect)?;
        }
        let digest = digest_json_parts_hex(&[&"bm/share-proposal/1", &proposal])
            .map_err(|_| DenyReason::InvalidContract)?;
        Ok(Self {
            proposal,
            digest,
            state: PublicationState::Proposed,
            approvals: BTreeMap::new(),
            generation: 1,
        })
    }

    pub fn state(&self) -> PublicationState {
        self.state
    }
    pub fn digest(&self) -> &str {
        &self.digest
    }
    pub fn generation(&self) -> u64 {
        self.generation
    }

    fn check_live(&self, view: &AuthoritySnapshot<'_>) -> Decision<()> {
        self.proposal.expires.check(view.now)?;
        let original = &self.proposal.expected_stamp;
        require(
            original.space_id == view.stamp.space_id
                && original.store_incarnation == view.stamp.store_incarnation
                && original.authority_revision <= view.stamp.authority_revision,
            DenyReason::StaleAuthority,
        )?;
        let target = &self.proposal.target;
        let grant = grant_id(&target.audience)?;
        require(
            target.controllers.is_subset(view.controllers)
                && target.dependencies.iter().all(|d| {
                    matches!(d,Dependency::Grant{id,..} if id == grant)
                        || view.dependencies.contains(d)
                }),
            DenyReason::Revoked,
        )
    }

    #[inline(never)]
    pub fn vote(
        &mut self,
        view: &AuthoritySnapshot<'_>,
        request: &RequestContext,
        expected_digest: &str,
        approve: bool,
    ) -> Decision<()> {
        require(
            matches!(
                self.state,
                PublicationState::Proposed | PublicationState::Approved
            ),
            DenyReason::InvalidTransition,
        )?;
        require(expected_digest == self.digest, DenyReason::StaleAuthority)?;
        require(
            request.effect.operation == Operation::ApproveShare,
            DenyReason::TargetDenied,
        )?;
        view.check_request(request)?;
        self.check_live(view)?;
        let who = &request.binding.actor_ref;
        let controllers = &self.proposal.target.controllers;
        require(
            controllers.iter().any(|c| &c.subject == who),
            DenyReason::TargetDenied,
        )?;
        if !approve {
            self.state = PublicationState::Rejected;
            return Ok(());
        }
        self.approvals.insert(
            who.clone(),
            Approval {
                binding: request.binding.clone(),
                effect: request.effect.clone(),
            },
        );
        if controllers
            .iter()
            .all(|c| self.approvals.contains_key(&c.subject))
        {
            self.state = PublicationState::Approved;
        }
        Ok(())
    }

    /// `approvers` is resolved afresh from the publication transaction's current root.
    #[inline(never)]
    pub fn publish(
        &mut self,
        view: &AuthoritySnapshot<'_>,
        request: &RequestContext,
        expected_digest: &str,
        output: &VersionRef,
        approvers: &[AuthoritySnapshot<'_>],
    ) -> Decision<&AccessEnvelope> {
        require(
            request.effect.operation == Operation::PublishShare,
            DenyReason::TargetDenied,
        )?;
        view.check_request(request)?;
        require(
            expected_digest == self.digest && output == &self.proposal.output,
            DenyReason::StaleAuthority,
        )?;
        require(
            self.state == PublicationState::Approved,
            DenyReason::ApprovalRequired,
        )?;
        self.check_live(view)?;
        require(
            approvers.len() == self.approvals.len(),
            DenyReason::ApprovalRequired,
        )?;
        for approval in self.approvals.values() {
            let current = approvers
                .iter()
                .find(|a| a.binding == &approval.binding && a.stamp == view.stamp)
                .ok_or(DenyReason::ApprovalRequired)?;
            current.check_request(&RequestContext {
                binding: approval.binding.clone(),
                effect: approval.effect.clone(),
                stamp: view.stamp.clone(),
            })?;
        }
        for rule in self.proposal.target.rules.rules() {
            rule.expires.check(view.now)?;
        }
        self.state = PublicationState::Published;
        Ok(&self.proposal.target)
    }

    #[inline(never)]
    pub fn restrict(
        &mut self,
        view: &AuthoritySnapshot<'_>,
        request: &RequestContext,
        narrowed: Option<RuleSet>,
    ) -> Decision<()> {
        require(
            request.effect.operation == Operation::Revoke,
            DenyReason::TargetDenied,
        )?;
        view.check_request(request)?;
        require(
            view.stamp.store_incarnation == self.proposal.expected_stamp.store_incarnation
                && view.stamp.space_id == self.proposal.output.space_id,
            DenyReason::StaleAuthority,
        )?;
        let target = &mut self.proposal.target;
        require(
            target
                .controllers
                .iter()
                .any(|c| c.subject == request.binding.actor_ref && view.controllers.contains(c)),
            DenyReason::TargetDenied,
        )?;
        if matches!(
            self.state,
            PublicationState::Proposed | PublicationState::Approved
        ) && narrowed.is_none()
        {
            self.state = PublicationState::Cancelled;
            return Ok(());
        }
        require(
            matches!(
                self.state,
                PublicationState::Published | PublicationState::Restricted
            ),
            DenyReason::InvalidTransition,
        )?;
        let id = grant_id(&target.audience)?.to_string();
        let before = Dependency::Grant {
            id: id.clone(),
            generation: self.generation,
        };
        require(view.dependencies.contains(&before), DenyReason::Revoked)?;
        let next = self
            .generation
            .checked_add(1)
            .ok_or(DenyReason::StaleAuthority)?;
        if let Some(rules) = narrowed {
            rules.validate(&target.space_id, view.limits.branches)?;
            require(
                target.rules.covers(&rules) && !rules.covers(&target.rules),
                DenyReason::WouldExpand,
            )?;
            target.rules = rules;
            target.dependencies.remove(&before);
            target.dependencies.insert(Dependency::Grant {
                id,
                generation: next,
            });
            self.state = PublicationState::Restricted;
        } else {
            self.state = PublicationState::Revoked;
        }
        self.generation = next;
        Ok(())
    }

    pub fn expire(&mut self, now: Option<u64>) -> Decision<()> {
        require(
            matches!(
                self.state,
                PublicationState::Proposed
                    | PublicationState::Approved
                    | PublicationState::Published
                    | PublicationState::Restricted
            ),
            DenyReason::InvalidTransition,
        )?;
        match self.proposal.expires.check(now) {
            Err(DenyReason::Expired) => {
                self.generation = self
                    .generation
                    .checked_add(1)
                    .ok_or(DenyReason::StaleAuthority)?;
                self.state = PublicationState::Expired;
                Ok(())
            }
            Err(reason) => Err(reason),
            Ok(()) => Err(DenyReason::InvalidTransition),
        }
    }

    pub fn published(&self) -> Decision<&AccessEnvelope> {
        require(
            matches!(
                self.state,
                PublicationState::Published | PublicationState::Restricted
            ),
            DenyReason::InvalidTransition,
        )?;
        Ok(&self.proposal.target)
    }
}

fn grant_id(audience: &Audience) -> Decision<&str> {
    match audience {
        Audience::Private(_) => Err(DenyReason::TargetDenied),
        Audience::Selected { grant_id, .. } => Ok(grant_id),
        Audience::Space { publication_id } => Ok(publication_id),
    }
}
