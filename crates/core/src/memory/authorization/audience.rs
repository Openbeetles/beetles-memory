use super::{canonical, require, Compartment, Decision, DenyReason, SubjectRef};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Audience {
    Private(SubjectRef),
    Selected {
        grant_id: String,
        recipients: BTreeSet<SubjectRef>,
    },
    Space {
        publication_id: String,
    },
}

impl Audience {
    /// Resolve exclusions once, against the SDK's verified current member set.
    pub fn freeze_exclusions(
        space: &str,
        grant_id: String,
        members: &BTreeSet<SubjectRef>,
        excluded: &BTreeSet<SubjectRef>,
    ) -> Decision<Self> {
        require(
            !excluded.is_empty() && excluded.is_subset(members),
            DenyReason::InvalidIdentity,
        )?;
        for member in members {
            member.in_space(space)?;
        }
        let result = Self::Selected {
            grant_id,
            recipients: members.difference(excluded).cloned().collect(),
        };
        result.validate(space)?;
        Ok(result)
    }

    pub fn validate(&self, space: &str) -> Decision<()> {
        require(canonical(space), DenyReason::InvalidIdentity)?;
        match self {
            Self::Private(member) => member.in_space(space),
            Self::Selected {
                grant_id,
                recipients,
            } => {
                require(
                    canonical(grant_id) && !recipients.is_empty(),
                    DenyReason::InvalidContract,
                )?;
                for member in recipients {
                    member.in_space(space)?;
                }
                Ok(())
            }
            Self::Space { publication_id } => {
                require(canonical(publication_id), DenyReason::InvalidIdentity)
            }
        }
    }

    pub(super) fn covers(&self, recipient: &Recipient) -> bool {
        match (self, recipient) {
            (Self::Private(member), Recipient::Instance(who)) => member == who,
            (Self::Selected { recipients, .. }, Recipient::Instance(who)) => {
                recipients.contains(who)
            }
            (Self::Space { .. }, _) => true,
            _ => false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Recipient {
    Instance(SubjectRef),
    /// Only permitted on an explicitly approved space publication.
    SpaceMember,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Participation {
    SelfOnly,
    Scoped(Compartment),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Operation {
    Mount,
    Read,
    Derive,
    Write,
    Correct,
    Forget,
    Share,
    Revoke,
    Project,
    Disclose,
    Export,
    Restore,
    ManageSubject,
    GrowPersona,
    RunIdle,
    ApproveShare,
    PublishShare,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Destination {
    Local,
    Conversation {
        channel_id: String,
        conversation_id: String,
        receiver: SubjectRef,
    },
    Provider(String),
    Tool(String),
    Operator(String),
    PublicExport(String),
    ControlledBackup(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Purpose {
    Interaction,
    Continuity,
    LearnFacts,
    LearnProcedures,
    GrowPersona,
    Administration,
    ExplicitWrite,
    Disclosure,
    Backup,
    Migration,
    Maintenance,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Effect {
    pub operation: Operation,
    pub purpose: Purpose,
    pub destination: Destination,
    pub idle: bool,
}

impl Effect {
    pub(super) fn validate(&self, space: &str) -> Decision<()> {
        match &self.destination {
            Destination::Local => Ok(()),
            Destination::Conversation {
                channel_id,
                conversation_id,
                receiver,
            } => {
                receiver.in_space(space)?;
                require(
                    canonical(channel_id) && canonical(conversation_id),
                    DenyReason::InvalidIdentity,
                )
            }
            Destination::Provider(id)
            | Destination::Tool(id)
            | Destination::Operator(id)
            | Destination::PublicExport(id)
            | Destination::ControlledBackup(id) => {
                require(canonical(id), DenyReason::InvalidIdentity)
            }
        }
    }
}

/// The tuple stays indivisible throughout intersection and narrowing.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Branch {
    pub recipient: Recipient,
    pub participation: Participation,
    pub effect: Effect,
}

impl Branch {
    pub(super) fn validate(&self, space: &str) -> Decision<()> {
        self.effect.validate(space)?;
        match &self.recipient {
            Recipient::Instance(subject) => {
                subject.in_space(space)?;
                if let Participation::Scoped(scope) = &self.participation {
                    scope.validate(subject)?;
                }
            }
            Recipient::SpaceMember => require(
                self.participation == Participation::SelfOnly,
                DenyReason::InvalidIdentity,
            )?,
        }
        Ok(())
    }

    fn space_branch(&self) -> Option<Self> {
        (self.participation == Participation::SelfOnly
            && matches!(self.recipient, Recipient::Instance(_)))
        .then(|| Self {
            recipient: Recipient::SpaceMember,
            ..self.clone()
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Expiry {
    Until(u64),
    Unbounded,
}

impl Expiry {
    pub fn check(self, now: Option<u64>) -> Decision<()> {
        if let Self::Until(end) = self {
            require(
                now.ok_or(DenyReason::ClockUnavailable)? < end,
                DenyReason::Expired,
            )?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccessRule {
    pub branch: Branch,
    pub expires: Expiry,
}

/// Strictly ordered by the entire branch. At most two lookups per input branch,
/// including the explicit future-member branch. No Cartesian products.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RuleSet(Vec<AccessRule>);

impl RuleSet {
    pub fn new(mut rules: Vec<AccessRule>, limit: usize) -> Decision<Self> {
        require(rules.len() <= limit, DenyReason::BudgetExceeded)?;
        rules.sort_unstable_by(|a, b| a.branch.cmp(&b.branch).then(b.expires.cmp(&a.expires)));
        rules.dedup_by(|a, b| a.branch == b.branch);
        // SpaceMember sorts after concrete instances. Keep a named branch only
        // when it can authorize something beyond the matching space branch.
        let split = rules.partition_point(|r| matches!(r.branch.recipient, Recipient::Instance(_)));
        if split < rules.len() {
            let mut space = Self(rules.split_off(split));
            rules.retain(|r| !space.subsumed(r));
            rules.append(&mut space.0);
        }
        let result = Self(rules);
        require(!result.0.is_empty(), DenyReason::NoIntersection)?;
        Ok(result)
    }

    pub fn rules(&self) -> &[AccessRule] {
        &self.0
    }

    pub fn validate(&self, space: &str, limit: usize) -> Decision<()> {
        require(self.0.len() <= limit, DenyReason::BudgetExceeded)?;
        require(
            !self.0.is_empty() && self.0.windows(2).all(|w| w[0].branch < w[1].branch),
            DenyReason::InvalidContract,
        )?;
        for rule in &self.0 {
            rule.branch.validate(space)?;
            require(!self.subsumed(rule), DenyReason::InvalidContract)?;
        }
        Ok(())
    }

    fn subsumed(&self, rule: &AccessRule) -> bool {
        rule.branch.space_branch().and_then(|s| self.exact(&s)) >= Some(rule.expires)
    }

    fn exact(&self, key: &Branch) -> Option<Expiry> {
        self.0
            .binary_search_by(|r| r.branch.cmp(key))
            .ok()
            .map(|i| self.0[i].expires)
    }

    pub fn expiry(&self, key: &Branch) -> Option<Expiry> {
        self.exact(key)
            .max(key.space_branch().and_then(|b| self.exact(&b)))
    }

    pub fn covers(&self, other: &Self) -> bool {
        !other.0.is_empty()
            && other
                .0
                .iter()
                .all(|r| self.expiry(&r.branch) >= Some(r.expires))
    }

    pub fn intersect(&self, other: &Self, limit: usize) -> Decision<Self> {
        require(
            self.0.len() <= limit && other.0.len() <= limit,
            DenyReason::BudgetExceeded,
        )?;
        let mut rules = Vec::new();
        for r in self
            .0
            .iter()
            .chain(other.0.iter().filter(|r| self.exact(&r.branch).is_none()))
        {
            if let (Some(a), Some(b)) = (self.expiry(&r.branch), other.expiry(&r.branch)) {
                let expires = a.min(b);
                if r.branch
                    .space_branch()
                    .is_some_and(|s| self.exact(&s).min(other.exact(&s)) >= Some(expires))
                {
                    continue;
                }
                require(rules.len() < limit, DenyReason::BudgetExceeded)?;
                rules.push(AccessRule {
                    branch: r.branch.clone(),
                    expires,
                });
            }
        }
        Self::new(rules, limit)
    }
}
