use super::{Compartment, FactSlot, SubjectRef};
use crate::error::{Error, Result};
use crate::memory::{
    LongTermMemoryKind, RelationshipScope, SubjectId, SubjectRegistry, SubjectScopedRuntime,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrivateFactScope {
    mounted: SubjectRef,
    actor: SubjectRef,
    relationship: Option<RelationshipScope>,
}

impl PrivateFactScope {
    pub fn same_account(&self, other: &Self) -> bool {
        self.actor == other.actor && self.mounted == other.mounted
    }

    /// Account metadata is only a candidate bound. It never grants turn access.
    pub fn account_partition(&self) -> Self {
        Self {
            mounted: self.mounted.clone(),
            actor: self.actor.clone(),
            relationship: None,
        }
    }

    /// A delegated conversation cannot be reduced to the agent id alone.
    /// Non-delegated operator records can bind evidence to that same agent.
    pub fn permits_fact_audience(&self, policy: &MemorySubjectVisibilityPolicy) -> bool {
        match policy {
            MemorySubjectVisibilityPolicy::Private(scope) => scope.as_ref() == self,
            MemorySubjectVisibilityPolicy::OnlySubjects(ids) => {
                self.actor == self.mounted
                    && self.relationship.is_none()
                    && ids.len() == 1
                    && ids[0] == self.mounted.audience_subject()
            }
            _ => false,
        }
    }

    pub fn permits_turn(&self, turn: &crate::memory::TranscriptTurnRecord) -> bool {
        turn.source_scope.as_deref() == Some(self)
            && turn.subject == self.mounted.subject_id
            && turn.key.memory_space_id == self.mounted.space_id
    }

    pub fn permits_turn_header(&self, header: &crate::memory::TranscriptTurnHeader) -> bool {
        header.source_scope.as_deref() == Some(self)
            && header.mounted_subject_id == self.mounted.subject_id
            && header.key.memory_space_id == self.mounted.space_id
    }

    pub fn resolve(registry: &SubjectRegistry, runtime: &SubjectScopedRuntime) -> Result<Self> {
        if registry.memory_space_id != runtime.memory_space_id {
            return Err(Error::config_code("private_fact_scope", "space_mismatch"));
        }
        let scope = Self {
            mounted: registry.active_ref(&runtime.mounted_subject_id)?,
            actor: registry.active_ref(&runtime.actor_subject_id)?,
            relationship: runtime.relationship_scope.clone(),
        };
        scope.validate()?;
        Ok(scope)
    }

    /// A background worker belonging to the mounted agent may process an
    /// approved source. An unrelated user of that same agent may not.
    pub fn authorize_learning_worker(
        &self,
        registry: &SubjectRegistry,
        worker: &SubjectScopedRuntime,
    ) -> Result<()> {
        let current = Self::resolve(registry, worker)?;
        if current.mounted != self.mounted
            || registry.active_ref(&self.actor.subject_id)? != self.actor
            || (&current != self && current.actor != self.mounted)
        {
            return Err(Error::config_code(
                "post_turn_governance_scope",
                "source_actor_mismatch",
            ));
        }
        Ok(())
    }

    pub fn relationship(&self) -> Option<&RelationshipScope> {
        self.relationship.as_ref()
    }

    pub(crate) fn validate(&self) -> Result<()> {
        if self.mounted.validate().is_err()
            || self.actor.in_space(&self.mounted.space_id).is_err()
            || self.relationship.as_ref().is_some_and(|r| {
                !super::canonical(&r.relationship_id)
                    || !super::canonical(&r.channel)
                    || r.conversation_id
                        .as_deref()
                        .is_some_and(|id| !super::canonical(id))
            })
        {
            return Err(Error::config_code("private_fact_scope", "invalid_binding"));
        }
        Ok(())
    }

    pub fn mounted(&self) -> &SubjectRef {
        &self.mounted
    }
    pub fn actor(&self) -> &SubjectRef {
        &self.actor
    }

    pub fn fact_id(&self, kind: LongTermMemoryKind, topic: &str) -> Option<String> {
        self.validate().ok()?;
        let mut slot = FactSlot::private(
            self.mounted.clone().into_owner(),
            Compartment::Account(self.actor.clone().into_owner()),
            kind,
            topic,
        )
        .ok()?;
        if let Some(edge) = &self.relationship {
            slot.isolation_key = crate::compact_runtime::digest::digest_json_parts_hex(&[
                &"bm/relationship-isolation/1",
                &slot.isolation_key,
                edge,
            ])
            .ok()?;
        }
        slot.fact_id().ok()
    }
}

/// accepted long-term owner 对挂载主体的持久可见性策略。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Hash)]
#[serde(rename_all = "snake_case")]
pub enum MemorySubjectVisibilityPolicy {
    Private(Box<PrivateFactScope>),
    AllSubjects,
    OnlySubjects(Vec<SubjectId>),
    HiddenFromSubjects(Vec<SubjectId>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemorySubjectVisibilityDecision {
    Allowed,
    Denied,
}

impl MemorySubjectVisibilityPolicy {
    pub fn validate_canonical(&self) -> Result<()> {
        let subject_ids = match self {
            Self::Private(scope) => return scope.validate(),
            Self::AllSubjects => return Ok(()),
            Self::OnlySubjects(subject_ids) | Self::HiddenFromSubjects(subject_ids) => subject_ids,
        };
        if subject_ids.is_empty()
            || subject_ids
                .iter()
                .any(|subject_id| subject_id.trim().is_empty() || subject_id != subject_id.trim())
            || subject_ids.windows(2).any(|pair| pair[0] >= pair[1])
        {
            return Err(Error::config(
                "long_term_subject_visibility",
                "subject visibility sets must be non-empty, trimmed, unique, and strictly sorted",
            ));
        }
        Ok(())
    }

    /// Compare canonical policies over all possible members, including future
    /// registrations. A private fact cannot move between identity partitions.
    pub fn is_narrowing_of(&self, prior: &Self) -> bool {
        use MemorySubjectVisibilityPolicy::*;
        match (self, prior) {
            (Private(a), Private(b)) => a == b,
            (Private(_), _) | (_, Private(_)) => false,
            (_, AllSubjects) => true,
            (OnlySubjects(a), OnlySubjects(b)) | (HiddenFromSubjects(b), HiddenFromSubjects(a)) => {
                a.iter().all(|id| b.binary_search(id).is_ok())
            }
            (OnlySubjects(a), HiddenFromSubjects(b)) => {
                a.iter().all(|id| !super::instance::excluded_by(b, id))
            }
            _ => false,
        }
    }

    /// Combine two canonical input policies without promoting either source.
    pub fn intersection(&self, other: &Self) -> Option<Self> {
        use MemorySubjectVisibilityPolicy::*;
        if self.is_narrowing_of(other) {
            return Some(self.clone());
        }
        if other.is_narrowing_of(self) {
            return Some(other.clone());
        }
        match (self, other) {
            // Combining evidence may keep the same private partition even though
            // an in-place ChangeScope may never move a fact into that partition.
            (Private(scope), policy) | (policy, Private(scope)) => (policy
                .decision_for_subject(&scope.mounted().audience_subject())
                .ok()?
                == MemorySubjectVisibilityDecision::Allowed)
                .then(|| Private(scope.clone())),
            (HiddenFromSubjects(a), HiddenFromSubjects(b)) => {
                let mut excluded = a.clone();
                excluded.extend_from_slice(b);
                excluded.sort_unstable();
                excluded.dedup();
                Some(HiddenFromSubjects(excluded))
            }
            (OnlySubjects(a), policy) | (policy, OnlySubjects(a)) => {
                let selected: Vec<_> = a
                    .iter()
                    .filter(|id| match policy {
                        OnlySubjects(b) => b.binary_search(id).is_ok(),
                        HiddenFromSubjects(b) => !super::instance::excluded_by(b, id),
                        _ => false,
                    })
                    .cloned()
                    .collect();
                (!selected.is_empty()).then_some(OnlySubjects(selected))
            }
            _ => None,
        }
    }

    /// A physical graph can be shared by multiple actors of one mounted
    /// subject. This proves placement only. It never grants a caller access.
    pub fn permits_graph_placement(
        &self,
        memory_space_id: &str,
        mounted_subject_id: &str,
    ) -> Result<bool> {
        if let Self::Private(scope) = self {
            scope.validate()?;
            return Ok(scope.mounted().space_id == memory_space_id
                && scope.mounted().subject_id == mounted_subject_id);
        }
        Ok(self.decision_for_subject(mounted_subject_id)?
            == MemorySubjectVisibilityDecision::Allowed)
    }

    pub fn decision_for_subject(
        &self,
        mounted_subject_id: &str,
    ) -> Result<MemorySubjectVisibilityDecision> {
        self.validate_canonical()?;
        if mounted_subject_id.trim().is_empty() || mounted_subject_id != mounted_subject_id.trim() {
            return Err(Error::config(
                "long_term_subject_visibility",
                "mounted subject id must be non-empty and canonical",
            ));
        }
        Ok(match self {
            Self::Private(_) => MemorySubjectVisibilityDecision::Denied,
            Self::AllSubjects => MemorySubjectVisibilityDecision::Allowed,
            Self::OnlySubjects(subject_ids) => {
                if subject_ids
                    .binary_search_by(|subject_id| subject_id.as_str().cmp(mounted_subject_id))
                    .is_ok()
                {
                    MemorySubjectVisibilityDecision::Allowed
                } else {
                    MemorySubjectVisibilityDecision::Denied
                }
            }
            Self::HiddenFromSubjects(subject_ids) => {
                if super::instance::excluded_by(subject_ids, mounted_subject_id) {
                    MemorySubjectVisibilityDecision::Denied
                } else {
                    MemorySubjectVisibilityDecision::Allowed
                }
            }
        })
    }
}

impl MemorySubjectVisibilityPolicy {
    pub fn private_for(registry: &SubjectRegistry, runtime: &SubjectScopedRuntime) -> Result<Self> {
        Ok(Self::Private(Box::new(PrivateFactScope::resolve(
            registry, runtime,
        )?)))
    }

    pub fn private_scope(&self) -> Option<&PrivateFactScope> {
        if let Self::Private(scope) = self {
            Some(scope)
        } else {
            None
        }
    }

    pub fn decision_for_runtime(
        &self,
        registry: &SubjectRegistry,
        runtime: &SubjectScopedRuntime,
    ) -> Result<MemorySubjectVisibilityDecision> {
        let mut current = PrivateFactScope::resolve(registry, runtime)?;
        if let Self::Private(scope) = self {
            if **scope == current {
                return Ok(MemorySubjectVisibilityDecision::Allowed);
            }
            current.mounted = current.mounted.into_owner();
            current.actor = current.actor.into_owner();
            return Ok(if **scope == current {
                MemorySubjectVisibilityDecision::Allowed
            } else {
                MemorySubjectVisibilityDecision::Denied
            });
        }
        self.decision_for_subject(&current.mounted.into_owner().subject_id)
    }
}

/// Immutable learning inputs resolved together for a single SDK operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubjectLearningScope {
    pub source: PrivateFactScope,
    pub controls: super::LearningControls,
}

impl SubjectLearningScope {
    pub fn resolve(registry: &SubjectRegistry, runtime: &SubjectScopedRuntime) -> Result<Self> {
        Ok(Self {
            source: PrivateFactScope::resolve(registry, runtime)?,
            controls: registry.learning_controls(&runtime.mounted_subject_id),
        })
    }

    #[cfg(any(test, feature = "nonproduction-replay-harness"))]
    pub(crate) fn fixture(agent: &str) -> Self {
        Self::resolve(
            &SubjectRegistry::single_agent_default("test-owner", agent).unwrap(),
            &SubjectScopedRuntime::single_agent_default("test-owner", agent, None).unwrap(),
        )
        .unwrap()
    }
}
