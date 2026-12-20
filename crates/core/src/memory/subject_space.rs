#[allow(unused_imports)]
use crate::compact_runtime::CompactBTreeExt;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

use super::{
    default_agent_subject_id, default_memory_space_id, primary_human_subject_id,
    system_governor_subject_id, MemorySpaceId, RelationshipId, RelationshipScope, SubjectId,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubjectKind {
    SystemGovernor,
    HumanUser,
    AgentPersona,
}

impl SubjectKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::SystemGovernor => "system_governor",
            Self::HumanUser => "human_user",
            Self::AgentPersona => "agent_persona",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubjectVisibility {
    Hidden,
    Visible,
    AuditOnly,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubjectLifecycleState {
    #[default]
    Active,
    Suspended,
    Migrating,
    Retired,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubjectSoulSurface {
    SelfAuthoredCore,
    SelfContinuity,
    PrivateGarden,
    InnerLife,
    RelationshipExperience,
    ProceduralTraces,
    SoulFeedback,
    GrowthRevisionLedger,
}

impl SubjectSoulSurface {
    pub const fn label(self) -> &'static str {
        match self {
            Self::SelfAuthoredCore => "self_authored_core",
            Self::SelfContinuity => "self_continuity",
            Self::PrivateGarden => "private_garden",
            Self::InnerLife => "inner_life",
            Self::RelationshipExperience => "relationship_experience",
            Self::ProceduralTraces => "procedural_traces",
            Self::SoulFeedback => "soul_feedback",
            Self::GrowthRevisionLedger => "growth_revision_ledger",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubjectSoulBinding {
    pub soul_id: String,
    pub owner_subject_id: SubjectId,
    pub surfaces: Vec<SubjectSoulSurface>,
}

impl SubjectSoulBinding {
    pub fn canonical_surfaces() -> Vec<SubjectSoulSurface> {
        vec![
            SubjectSoulSurface::SelfAuthoredCore,
            SubjectSoulSurface::SelfContinuity,
            SubjectSoulSurface::PrivateGarden,
            SubjectSoulSurface::InnerLife,
            SubjectSoulSurface::RelationshipExperience,
            SubjectSoulSurface::ProceduralTraces,
            SubjectSoulSurface::SoulFeedback,
            SubjectSoulSurface::GrowthRevisionLedger,
        ]
    }

    pub fn agent_persona(subject_id: impl Into<SubjectId>) -> Self {
        let subject_id = subject_id.into();
        Self {
            soul_id: format!("soul:{}", encode_subject_id_for_suffix(&subject_id)),
            owner_subject_id: subject_id,
            surfaces: Self::canonical_surfaces(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubjectDescriptor {
    pub learning_controls: super::authorization::LearningControls,
    pub incarnation: u64,
    pub subject_id: SubjectId,
    pub kind: SubjectKind,
    pub display_name: String,
    pub visibility: SubjectVisibility,
    pub lifecycle_state: SubjectLifecycleState,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub metadata: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub soul_binding: Option<SubjectSoulBinding>,
}

impl SubjectDescriptor {
    pub fn new(
        subject_id: impl Into<SubjectId>,
        kind: SubjectKind,
        display_name: impl Into<String>,
        visibility: SubjectVisibility,
    ) -> Self {
        Self {
            learning_controls: super::authorization::LearningControls::STANDARD,
            incarnation: 1,
            subject_id: subject_id.into().trim().to_string(),
            kind,
            display_name: display_name.into().trim().to_string(),
            visibility,
            lifecycle_state: SubjectLifecycleState::Active,
            metadata: BTreeMap::new(),
            tags: Vec::new(),
            soul_binding: None,
        }
    }

    pub fn agent_persona(
        subject_id: impl Into<SubjectId>,
        display_name: impl Into<String>,
    ) -> Self {
        let subject_id = subject_id.into();
        let mut descriptor = Self::new(
            subject_id.clone(),
            SubjectKind::AgentPersona,
            display_name,
            SubjectVisibility::Visible,
        );
        descriptor.soul_binding = Some(SubjectSoulBinding::agent_persona(subject_id));
        descriptor
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubjectContractValidation {
    pub accepted: bool,
    pub reason: String,
}

impl SubjectContractValidation {
    pub fn accepted() -> Self {
        Self {
            accepted: true,
            reason: "accepted".to_string(),
        }
    }

    pub fn rejected(reason: impl Into<String>) -> Self {
        Self {
            accepted: false,
            reason: reason.into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RetiredBinding {
    pub(super) soul_id: Option<String>,
    pub(super) relationships: Vec<SubjectRelationshipEdge>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubjectRegistry {
    pub memory_space_id: MemorySpaceId,
    pub subjects: Vec<SubjectDescriptor>,
    // Entry i is the immutable Soul binding (if any) of retired incarnation i + 1.
    // Length is the sole retirement watermark, including for non-persona subjects.
    pub(super) retired: BTreeMap<SubjectId, Vec<RetiredBinding>>,
}

impl SubjectRegistry {
    pub fn learning_controls(&self, subject: &str) -> super::authorization::LearningControls {
        self.subject(subject)
            .filter(|row| row.lifecycle_state == SubjectLifecycleState::Active)
            .map(|row| row.learning_controls)
            .unwrap_or(super::authorization::LearningControls::DISABLED)
    }

    pub fn empty(memory_space_id: impl Into<MemorySpaceId>) -> Self {
        Self {
            memory_space_id: memory_space_id.into().trim().to_string(),
            subjects: Vec::new(),
            retired: BTreeMap::new(),
        }
    }

    pub fn single_agent_default(owner_id: &str, agent_id: &str) -> Result<Self, String> {
        Self::single_agent_default_with_user(owner_id, agent_id, None)
    }

    pub fn single_agent_default_with_user(
        owner_id: &str,
        agent_id: &str,
        user_id: Option<&str>,
    ) -> Result<Self, String> {
        let agent_subject_id = default_agent_subject_id(agent_id);
        Self::single_agent_default_with_subject(owner_id, agent_id, user_id, &agent_subject_id)
    }

    pub fn single_agent_default_with_subject(
        owner_id: &str,
        agent_id: &str,
        user_id: Option<&str>,
        agent_subject_id: &str,
    ) -> Result<Self, String> {
        let owner_id = checked_non_empty(owner_id, "owner_id")?;
        let _agent_id = checked_non_empty(agent_id, "agent_id")?;
        let human_user_id = checked_non_empty(user_id.unwrap_or(owner_id), "user_id")?;
        let agent_subject_id = checked_non_empty(agent_subject_id, "agent_subject_id")?;
        let mut registry = Self::empty(default_memory_space_id(owner_id));

        registry.upsert_subject(SubjectDescriptor::new(
            system_governor_subject_id(owner_id),
            SubjectKind::SystemGovernor,
            "System Governor",
            SubjectVisibility::Hidden,
        ))?;
        registry.upsert_subject(SubjectDescriptor::new(
            primary_human_subject_id(human_user_id),
            SubjectKind::HumanUser,
            "Primary Human User",
            SubjectVisibility::Visible,
        ))?;
        registry.upsert_subject(SubjectDescriptor::agent_persona(
            agent_subject_id,
            "Default Agent",
        ))?;

        let validation = registry.validate_contract();
        if validation.accepted {
            Ok(registry)
        } else {
            Err(validation.reason)
        }
    }

    pub fn upsert_subject(&mut self, subject: SubjectDescriptor) -> Result<(), String> {
        if subject.subject_id.trim().is_empty() {
            return Err("subject_id_empty".to_string());
        }
        if subject.subject_id != subject.subject_id.trim() {
            return Err("subject_id_non_canonical".to_string());
        }
        if subject.subject_id.chars().any(char::is_control) {
            return Err("subject_id_non_canonical".into());
        }
        if let Some(existing) = self.subject(&subject.subject_id) {
            if existing == &subject {
                return Ok(());
            }
            if existing.lifecycle_state == SubjectLifecycleState::Retired {
                return Err("subject_retired".into());
            }
            if existing.kind != subject.kind
                || existing.incarnation != subject.incarnation
                || (existing.incarnation > 1 && existing.soul_binding != subject.soul_binding)
            {
                return Err("subject_identity_change".into());
            }
        } else if self.retired.contains_key(&subject.subject_id) || subject.incarnation != 1 {
            return Err("subject_initial_incarnation_invalid".into());
        }
        if !self.valid_incarnation_before_retirement(&subject) {
            return Err("subject_incarnation_invalid".into());
        }
        if subject.lifecycle_state == SubjectLifecycleState::Retired {
            self.retired
                .entry(subject.subject_id.clone())
                .or_default()
                .push(RetiredBinding {
                    soul_id: subject.soul_binding.as_ref().map(|s| s.soul_id.clone()),
                    relationships: Vec::new(),
                });
        }
        if let Some(existing) = self
            .subjects
            .iter_mut()
            .find(|s| s.subject_id == subject.subject_id)
        {
            *existing = subject;
        } else {
            self.subjects.push(subject);
        }
        Ok(())
    }

    pub fn retired_through(&self, id: &str) -> u64 {
        self.retired
            .get(id)
            .map_or(0, |entries| entries.len() as u64)
    }

    /// A missing binding for a verified non-persona is distinct from an unknown instance.
    pub fn retired_soul_id(
        &self,
        target: &super::authorization::SubjectRef,
    ) -> crate::Result<Option<&str>> {
        let entry = target
            .incarnation
            .checked_sub(1)
            .and_then(|n| usize::try_from(n).ok())
            .filter(|_| target.space_id == self.memory_space_id)
            .and_then(|i| self.retired.get(&target.subject_id)?.get(i))
            .ok_or_else(|| {
                crate::Error::config_code("subject_registry", "unknown_retired_instance")
            })?;
        Ok(entry.soul_id.as_deref())
    }

    pub(super) fn preserves_retirements(&self, old: &Self) -> bool {
        old.retired.iter().all(|(id, entries)| {
            self.retired
                .get(id)
                .is_some_and(|next| next.starts_with(entries))
        })
    }

    fn valid_incarnation_before_retirement(&self, subject: &SubjectDescriptor) -> bool {
        self.retired_through(&subject.subject_id).checked_add(1) == Some(subject.incarnation)
    }

    /// Registration of a new instance is distinct from editing a live descriptor.
    /// The Store must CAS the expected instance and the registry's authority root.
    pub fn recreate_subject(
        &mut self,
        retired: &super::authorization::SubjectRef,
        mut fresh: SubjectDescriptor,
    ) -> Result<super::authorization::SubjectRef, String> {
        if retired.space_id != self.memory_space_id
            || retired.subject_id != fresh.subject_id
            || self.retired_through(&fresh.subject_id) != retired.incarnation
            || fresh.incarnation != 1
            || fresh.lifecycle_state != SubjectLifecycleState::Active
        {
            return Err("subject_recreation_mismatch".into());
        }
        let index = self
            .subjects
            .iter()
            .position(|s| {
                s.subject_id == retired.subject_id
                    && s.lifecycle_state == SubjectLifecycleState::Retired
                    && s.incarnation == retired.incarnation
            })
            .ok_or_else(|| "subject_retirement_missing".to_string())?;
        fresh.incarnation = retired
            .incarnation
            .checked_add(1)
            .ok_or_else(|| "subject_incarnation_exhausted".to_string())?;
        let identity = super::authorization::SubjectRef::new(
            &self.memory_space_id,
            &fresh.subject_id,
            fresh.incarnation,
        )
        .map_err(|_| "subject_incarnation_invalid".to_string())?;
        if let Some(soul) = &mut fresh.soul_binding {
            soul.soul_id = identity
                .recreated_soul_id()
                .map_err(|_| "subject_soul_digest_invalid".to_string())?;
        }
        let old = std::mem::replace(&mut self.subjects[index], fresh);
        let validation = self.validate_contract();
        if !validation.accepted {
            self.subjects[index] = old;
            return Err(validation.reason);
        }
        Ok(identity)
    }

    pub fn subject(&self, subject_id: &str) -> Option<&SubjectDescriptor> {
        self.subjects
            .iter()
            .find(|subject| subject.subject_id == subject_id.trim())
    }

    pub fn active_ref(&self, id: &str) -> crate::Result<super::authorization::SubjectRef> {
        let subject = self
            .subject(id)
            .filter(|s| {
                s.lifecycle_state == SubjectLifecycleState::Active
                    && self.valid_incarnation_before_retirement(s)
            })
            .ok_or_else(|| crate::Error::config_code("subject_registry", "subject_inactive"))?;
        super::authorization::SubjectRef::new(&self.memory_space_id, id, subject.incarnation)
            .map_err(|_| crate::Error::config_code("subject_registry", "invalid_subject_ref"))
    }

    pub fn registered_subject_ids(&self) -> Result<Vec<SubjectId>, String> {
        let validation = self.validate_contract();
        if !validation.accepted {
            return Err(validation.reason);
        }
        if self
            .subjects
            .iter()
            .any(|subject| subject.subject_id != subject.subject_id.trim())
        {
            return Err("subject_id_non_canonical".to_string());
        }
        let subject_ids = self
            .subjects
            .iter()
            .map(|subject| subject.subject_id.clone())
            .collect_btree_set()
            .into_iter()
            .collect::<Vec<_>>();
        if subject_ids.is_empty() {
            return Err("subject_registry_empty".to_string());
        }
        Ok(subject_ids)
    }

    pub fn system_governor(&self) -> Option<&SubjectDescriptor> {
        self.subjects
            .iter()
            .find(|subject| subject.kind == SubjectKind::SystemGovernor)
    }

    pub fn primary_human_user(&self) -> Option<&SubjectDescriptor> {
        self.subjects
            .iter()
            .find(|subject| subject.kind == SubjectKind::HumanUser)
    }

    pub fn default_agent(&self) -> Option<&SubjectDescriptor> {
        self.subjects
            .iter()
            .find(|subject| subject.kind == SubjectKind::AgentPersona)
    }

    pub fn validate_contract(&self) -> SubjectContractValidation {
        if self.memory_space_id.trim().is_empty() {
            return SubjectContractValidation::rejected("memory_space_id_empty");
        }
        if self.memory_space_id != self.memory_space_id.trim() {
            return SubjectContractValidation::rejected("memory_space_id_non_canonical");
        }
        if self.subjects.is_empty() {
            return SubjectContractValidation::rejected("subject_registry_empty");
        }

        let mut seen = BTreeSet::new();
        let mut soul_owner_ids = BTreeSet::new();
        for subject in &self.subjects {
            if subject.incarnation == 0 {
                return SubjectContractValidation::rejected("subject_incarnation_zero");
            }
            if subject.subject_id.trim().is_empty() {
                return SubjectContractValidation::rejected("subject_id_empty");
            }
            if subject.subject_id != subject.subject_id.trim() {
                return SubjectContractValidation::rejected("subject_id_non_canonical");
            }
            let valid_instance = if subject.lifecycle_state == SubjectLifecycleState::Retired {
                self.retired_through(&subject.subject_id) == subject.incarnation
                    && self.retired[&subject.subject_id]
                        .last()
                        .and_then(|s| s.soul_id.as_deref())
                        == subject.soul_binding.as_ref().map(|s| s.soul_id.as_str())
            } else {
                self.valid_incarnation_before_retirement(subject)
            };
            if !valid_instance || subject.subject_id.chars().any(char::is_control) {
                return SubjectContractValidation::rejected("subject_incarnation_invalid");
            }
            if let Some(entries) = self.retired.get(&subject.subject_id) {
                for soul in entries.iter().take((subject.incarnation - 1) as usize) {
                    match &soul.soul_id {
                        Some(id)
                            if !id.is_empty()
                                && id.trim() == id
                                && soul_owner_ids.insert(id.clone()) =>
                        {
                            ()
                        }
                        None if subject.kind != SubjectKind::AgentPersona => (),
                        _ => return SubjectContractValidation::rejected("invalid_retired_soul"),
                    }
                }
            }
            if !seen.insert(subject.subject_id.clone()) {
                return SubjectContractValidation::rejected("subject_id_duplicate");
            }
            if subject.display_name.trim().is_empty() {
                return SubjectContractValidation::rejected("subject_display_name_empty");
            }
            if subject
                .metadata
                .keys()
                .any(|key| is_forbidden_soul_metadata_key(key))
            {
                return SubjectContractValidation::rejected("subject_soul_metadata_forbidden");
            }
            match subject.kind {
                SubjectKind::SystemGovernor => {
                    if subject.soul_binding.is_some() {
                        return SubjectContractValidation::rejected(
                            "system_governor_soul_binding_forbidden",
                        );
                    }
                }
                SubjectKind::AgentPersona => {
                    let Some(soul) = subject.soul_binding.as_ref() else {
                        return SubjectContractValidation::rejected(
                            "agent_persona_soul_binding_required",
                        );
                    };
                    if soul.owner_subject_id != subject.subject_id {
                        return SubjectContractValidation::rejected("soul_owner_subject_mismatch");
                    }
                    if soul.soul_id.trim().is_empty() {
                        return SubjectContractValidation::rejected("soul_id_empty");
                    }
                    if soul.soul_id != soul.soul_id.trim() {
                        return SubjectContractValidation::rejected("soul_id_non_canonical");
                    }
                    if !soul_owner_ids.insert(soul.soul_id.clone()) {
                        return SubjectContractValidation::rejected("agent_persona_soul_shared");
                    }
                    if soul.surfaces != SubjectSoulBinding::canonical_surfaces() {
                        return SubjectContractValidation::rejected("soul_surfaces_not_exact");
                    }
                }
                SubjectKind::HumanUser => {}
            }
        }
        if self
            .retired
            .iter()
            .any(|(id, entries)| entries.is_empty() || !seen.contains(id))
        {
            return SubjectContractValidation::rejected("subject_retirement_invalid");
        }
        SubjectContractValidation::accepted()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubjectRelationshipKind {
    Governs,
    Represents,
    CollaboratesWith,
    Observes,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubjectRelationshipEdge {
    pub edge_id: String,
    pub from_subject_id: SubjectId,
    pub from_incarnation: u64,
    pub to_incarnation: u64,
    pub to_subject_id: SubjectId,
    pub kind: SubjectRelationshipKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relationship_id: Option<RelationshipId>,
    pub visibility: SubjectVisibility,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub policy_tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence_refs: Vec<String>,
}

impl SubjectRelationshipEdge {
    pub fn between(
        from: &SubjectDescriptor,
        to: &SubjectDescriptor,
        kind: SubjectRelationshipKind,
    ) -> Self {
        let mut edge = Self::new(&from.subject_id, &to.subject_id, kind);
        edge.from_incarnation = from.incarnation;
        edge.to_incarnation = to.incarnation;
        if from.incarnation != 1 || to.incarnation != 1 {
            edge.edge_id = format!("{}:{}:{}", edge.edge_id, from.incarnation, to.incarnation);
        }
        edge
    }

    pub fn new(
        from_subject_id: impl Into<SubjectId>,
        to_subject_id: impl Into<SubjectId>,
        kind: SubjectRelationshipKind,
    ) -> Self {
        let from_subject_id = from_subject_id.into().trim().to_string();
        let to_subject_id = to_subject_id.into().trim().to_string();
        let edge_id = format!(
            "subject-edge:{:?}:{}:{}",
            kind,
            encode_subject_id_for_suffix(&from_subject_id),
            encode_subject_id_for_suffix(&to_subject_id)
        );
        Self {
            edge_id,
            from_subject_id,
            from_incarnation: 1,
            to_incarnation: 1,
            to_subject_id,
            kind,
            relationship_id: None,
            visibility: SubjectVisibility::AuditOnly,
            policy_tags: Vec::new(),
            evidence_refs: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubjectRelationshipGraph {
    pub memory_space_id: MemorySpaceId,
    pub edges: Vec<SubjectRelationshipEdge>,
}

impl SubjectRelationshipGraph {
    pub fn empty(memory_space_id: impl Into<MemorySpaceId>) -> Self {
        Self {
            memory_space_id: memory_space_id.into().trim().to_string(),
            edges: Vec::new(),
        }
    }

    pub fn single_agent_default(registry: &SubjectRegistry) -> Result<Self, String> {
        let agent = registry
            .default_agent()
            .map(|subject| subject.subject_id.clone());
        let Some(agent_subject_id) = agent else {
            return Err("agent_persona_missing".to_string());
        };

        Self::single_agent_default_for_subject(registry, &agent_subject_id)
    }

    pub fn single_agent_default_for_subject(
        registry: &SubjectRegistry,
        agent_subject_id: &str,
    ) -> Result<Self, String> {
        let system = registry
            .system_governor()
            .ok_or_else(|| "system_governor_missing".to_string())?;
        let human = registry
            .primary_human_user()
            .ok_or_else(|| "human_user_missing".to_string())?;
        let agent = registry
            .subject(agent_subject_id)
            .ok_or_else(|| "agent_persona_missing".to_string())?;
        if agent.kind != SubjectKind::AgentPersona {
            return Err("agent_persona_required".to_string());
        }

        let mut graph = Self::empty(registry.memory_space_id.clone());
        graph.edges.push(SubjectRelationshipEdge::between(
            system,
            agent,
            SubjectRelationshipKind::Governs,
        ));
        graph.edges.push(SubjectRelationshipEdge::between(
            human,
            agent,
            SubjectRelationshipKind::CollaboratesWith,
        ));
        graph.edges.push(SubjectRelationshipEdge::between(
            agent,
            human,
            SubjectRelationshipKind::Represents,
        ));
        Ok(graph)
    }

    pub fn validate_against_registry(
        &self,
        registry: &SubjectRegistry,
    ) -> SubjectContractValidation {
        if self.memory_space_id.trim().is_empty() {
            return SubjectContractValidation::rejected("relationship_graph_space_empty");
        }
        if self.memory_space_id != registry.memory_space_id {
            return SubjectContractValidation::rejected("relationship_graph_space_mismatch");
        }
        for edge in &self.edges {
            if edge.edge_id.trim().is_empty() {
                return SubjectContractValidation::rejected("relationship_edge_id_empty");
            }
            let Some(from) = registry.subject(&edge.from_subject_id) else {
                return SubjectContractValidation::rejected("relationship_from_subject_missing");
            };
            let Some(to) = registry.subject(&edge.to_subject_id) else {
                return SubjectContractValidation::rejected("relationship_to_subject_missing");
            };
            if from.incarnation != edge.from_incarnation
                || to.incarnation != edge.to_incarnation
                || from.lifecycle_state == SubjectLifecycleState::Retired
                || to.lifecycle_state == SubjectLifecycleState::Retired
            {
                return SubjectContractValidation::rejected("relationship_endpoint_stale");
            }
        }
        SubjectContractValidation::accepted()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubjectScopedRuntime {
    pub memory_space_id: MemorySpaceId,
    pub mounted_subject_id: SubjectId,
    pub actor_subject_id: SubjectId,
    pub agent_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relationship_scope: Option<RelationshipScope>,
    pub projection_policy: String,
    pub write_policy: String,
}

impl SubjectScopedRuntime {
    pub fn single_agent_default(
        owner_id: &str,
        agent_id: &str,
        relationship_scope: Option<RelationshipScope>,
    ) -> Result<Self, String> {
        let owner_id = checked_non_empty(owner_id, "owner_id")?;
        let agent_id = checked_non_empty(agent_id, "agent_id")?;
        let agent_subject_id = default_agent_subject_id(agent_id);
        Ok(Self {
            memory_space_id: default_memory_space_id(owner_id),
            mounted_subject_id: agent_subject_id.clone(),
            actor_subject_id: agent_subject_id,
            agent_id: agent_id.to_string(),
            relationship_scope,
            projection_policy: "subject_aware_default".to_string(),
            write_policy: "subject_candidate_then_space_governance".to_string(),
        })
    }

    pub fn validate_against_registry(
        &self,
        registry: &SubjectRegistry,
    ) -> SubjectContractValidation {
        if self.memory_space_id != registry.memory_space_id {
            return SubjectContractValidation::rejected("runtime_space_mismatch");
        }
        if registry.active_ref(&self.mounted_subject_id).is_err() {
            return SubjectContractValidation::rejected("runtime_mounted_subject_inactive");
        }
        if registry.active_ref(&self.actor_subject_id).is_err() {
            return SubjectContractValidation::rejected("runtime_actor_subject_inactive");
        }
        if self.agent_id.trim().is_empty() {
            return SubjectContractValidation::rejected("runtime_agent_id_empty");
        }
        SubjectContractValidation::accepted()
    }
}

fn checked_non_empty<'a>(value: &'a str, field: &str) -> Result<&'a str, String> {
    let value = value.trim();
    if value.is_empty() {
        Err(format!("{field}_empty"))
    } else {
        Ok(value)
    }
}

fn is_forbidden_soul_metadata_key(key: &str) -> bool {
    matches!(
        key.trim().to_ascii_lowercase().as_str(),
        "soul"
            | "soul_id"
            | "self_authored_core"
            | "self_continuity"
            | "inner_life"
            | "private_garden"
            | "soul_feedback"
            | "growth_revision_ledger"
    )
}

fn encode_subject_id_for_suffix(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for byte in raw.trim().bytes() {
        let ch = byte as char;
        if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.') {
            out.push(ch);
        } else {
            out.push('_');
            const HEX: &[u8; 16] = b"0123456789abcdef";
            out.push(HEX[(byte >> 4) as usize] as char);
            out.push(HEX[(byte & 0x0f) as usize] as char);
        }
    }
    if out.is_empty() {
        "_".to_string()
    } else {
        out
    }
}
