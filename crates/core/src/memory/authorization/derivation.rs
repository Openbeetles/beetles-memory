use super::{
    canonical, identity::is_digest, require, Audience, AuthoritySnapshot, Decision, DenyReason,
    Destination, Effect, Limits, Operation, Partition, RequestContext, RuleSet, SubjectRef,
};
use crate::compact_runtime::digest::digest_json_parts_hex;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VersionRef {
    pub space_id: String,
    pub plane_tag: String,
    pub owner_id: String,
    pub revision: u64,
    pub content_digest: String,
}

impl VersionRef {
    pub fn validate(&self) -> Decision<()> {
        require(
            canonical(&self.space_id)
                && canonical(&self.plane_tag)
                && canonical(&self.owner_id)
                && self.revision > 0
                && is_digest(&self.content_digest),
            DenyReason::InvalidContract,
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum SourceLocator {
    Transcript {
        channel: String,
        conversation: String,
        turn: String,
        message: Option<String>,
    },
    Knowledge {
        collection: String,
        source: String,
        volume: String,
    },
    Perception {
        episode: String,
        media_digest: String,
        deletion_generation: u64,
    },
    Version,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceRef {
    pub version: VersionRef,
    pub origin_subject: SubjectRef,
    pub locator: SourceLocator,
    pub authority_generation: u64,
}

impl SourceRef {
    pub fn validate(&self, space: &str) -> Decision<()> {
        self.version.validate()?;
        self.origin_subject.in_space(space)?;
        require(
            self.version.space_id == space && self.authority_generation > 0,
            DenyReason::InvalidIdentity,
        )?;
        let valid = match &self.locator {
            SourceLocator::Transcript {
                channel,
                conversation,
                turn,
                message,
            } => {
                canonical(channel)
                    && canonical(conversation)
                    && canonical(turn)
                    && message.as_deref().is_none_or(canonical)
            }
            SourceLocator::Knowledge {
                collection,
                source,
                volume,
            } => canonical(collection) && canonical(source) && canonical(volume),
            SourceLocator::Perception {
                episode,
                media_digest,
                deletion_generation,
            } => canonical(episode) && is_digest(media_digest) && *deletion_generation != 0,
            SourceLocator::Version => true,
        };
        require(valid, DenyReason::InvalidContract)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Dependency {
    Source(SourceRef),
    Grant { id: String, generation: u64 },
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControllerRef {
    pub subject: SubjectRef,
    pub revision: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Restriction {
    NoExternal,
    NoExport,
    NoPublication,
    NoDerivation,
    SoulPrivate,
    PrivateGarden,
    Secret,
    Diagnostic,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccessEnvelope {
    pub space_id: String,
    pub partition: Partition,
    pub audience: Audience,
    pub rules: RuleSet,
    pub controllers: BTreeSet<ControllerRef>,
    pub dependencies: BTreeSet<Dependency>,
    pub restrictions: BTreeSet<Restriction>,
}

impl AccessEnvelope {
    pub fn validate(&self, limits: Limits) -> Decision<()> {
        let space = &self.space_id;
        require(
            !self.controllers.is_empty() && !self.dependencies.is_empty(),
            DenyReason::MissingDependency,
        )?;
        require(
            self.controllers.len() <= limits.dependencies
                && self.dependencies.len() <= limits.dependencies,
            DenyReason::BudgetExceeded,
        )?;
        self.partition.validate(space)?;
        self.audience.validate(space)?;
        self.rules.validate(space, limits.branches)?;
        let mut source = false;
        for dependency in &self.dependencies {
            match dependency {
                Dependency::Source(s) => {
                    s.validate(space)?;
                    source = true;
                }
                Dependency::Grant { id, generation } => require(
                    canonical(id) && *generation > 0,
                    DenyReason::InvalidContract,
                )?,
            }
        }
        require(source, DenyReason::MissingDependency)?;
        for controller in &self.controllers {
            controller.subject.in_space(space)?;
            require(controller.revision > 0, DenyReason::InvalidContract)?;
        }
        let grant = match (&self.partition, &self.audience) {
            (Partition::Private { subject, .. }, Audience::Private(owner)) if subject == owner => {
                None
            }
            (Partition::Selected { .. }, Audience::Selected { grant_id, .. }) => Some(grant_id),
            (Partition::Space { .. }, Audience::Space { publication_id }) => Some(publication_id),
            _ => return Err(DenyReason::InvalidContract),
        };
        if let Some(grant) = grant {
            require(
                self.dependencies
                    .iter()
                    .any(|d| matches!(d,Dependency::Grant{id,..} if id==grant)),
                DenyReason::MissingDependency,
            )?;
        }
        for r in self.rules.rules() {
            require(
                self.audience.covers(&r.branch.recipient),
                DenyReason::WouldExpand,
            )?;
            if let Partition::Private { compartment, .. } = &self.partition {
                require(
                    match &r.branch.participation {
                        super::Participation::SelfOnly => {
                            matches!(compartment, super::Compartment::Personal(_))
                        }
                        super::Participation::Scoped(scope) => scope == compartment,
                    },
                    DenyReason::WouldExpand,
                )?;
            }
        }
        Ok(())
    }

    pub fn policy_digest(&self) -> Decision<String> {
        digest_json_parts_hex(&[&"bm/access-envelope/1", self])
            .map_err(|_| DenyReason::InvalidContract)
    }

    pub(super) fn check_effect(&self, effect: &Effect) -> Decision<()> {
        for restriction in &self.restrictions {
            let denied = match restriction {
                Restriction::NoExternal => !matches!(effect.destination, Destination::Local),
                Restriction::NoExport => {
                    effect.operation == Operation::Export
                        || matches!(
                            effect.destination,
                            Destination::PublicExport(_) | Destination::ControlledBackup(_)
                        )
                }
                Restriction::NoDerivation => effect.operation == Operation::Derive,
                Restriction::NoPublication
                | Restriction::SoulPrivate
                | Restriction::PrivateGarden
                | Restriction::Secret
                | Restriction::Diagnostic => {
                    matches!(effect.operation, Operation::Share | Operation::PublishShare)
                }
            };
            require(!denied, DenyReason::TargetDenied)?;
        }
        Ok(())
    }
}

/// SDK-resolved version and its effective envelope from the same snapshot.
pub struct SourceInput<'a> {
    pub source: &'a SourceRef,
    pub envelope: &'a AccessEnvelope,
}

impl AuthoritySnapshot<'_> {
    pub(super) fn collect_sources(
        &self,
        inputs: &[SourceInput<'_>],
        target: &mut AccessEnvelope,
    ) -> Decision<()> {
        require(!inputs.is_empty(), DenyReason::MissingDependency)?;
        require(
            inputs.len() <= self.limits.dependencies,
            DenyReason::BudgetExceeded,
        )?;
        for input in inputs {
            input.source.validate(&self.stamp.space_id)?;
            let reference = Dependency::Source(input.source.clone());
            require(self.dependencies.contains(&reference), DenyReason::Revoked)?;
            for dependency in std::iter::once(&reference).chain(input.envelope.dependencies.iter())
            {
                target.dependencies.insert(dependency.clone());
                require(
                    target.dependencies.len() <= self.limits.dependencies,
                    DenyReason::BudgetExceeded,
                )?;
            }
            for controller in &input.envelope.controllers {
                target.controllers.insert(controller.clone());
                require(
                    target.controllers.len() <= self.limits.dependencies,
                    DenyReason::BudgetExceeded,
                )?;
            }
            target
                .restrictions
                .extend(input.envelope.restrictions.iter().copied());
        }
        Ok(())
    }

    /// The target is an explicit intent. Reject any broader branch instead of silently narrowing it.
    pub fn derive(
        &self,
        request: &RequestContext,
        inputs: &[SourceInput<'_>],
        mut target: AccessEnvelope,
    ) -> Decision<AccessEnvelope> {
        require(
            request.effect.operation == Operation::Derive,
            DenyReason::TargetDenied,
        )?;
        require(!inputs.is_empty(), DenyReason::MissingDependency)?;
        require(
            inputs.len() <= self.limits.dependencies,
            DenyReason::BudgetExceeded,
        )?;
        target
            .rules
            .validate(&self.stamp.space_id, self.limits.branches)?;
        let branch = self.check_request(request)?;
        let mut writer = branch.clone();
        writer.effect.operation = Operation::Write;
        self.effective_grants
            .expiry(&writer)
            .ok_or(DenyReason::TargetDenied)?
            .check(self.now)?;
        let mut ceiling = self
            .effective_grants
            .intersect(&target.rules, self.limits.branches)?;
        for input in inputs {
            self.check_input(&branch, input.envelope)?;
            ceiling = ceiling.intersect(&input.envelope.rules, self.limits.branches)?;
        }
        require(ceiling.covers(&target.rules), DenyReason::WouldExpand)?;
        self.collect_sources(inputs, &mut target)?;
        self.check_dependencies(&target)?;
        for rule in target.rules.rules() {
            rule.expires.check(self.now)?;
            target.check_effect(&rule.branch.effect)?;
        }
        Ok(target)
    }
}
