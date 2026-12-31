//! Materialized immutable `RecallReadView` built from a single-snapshot `RecallReadContext`.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use bm_core::compact_runtime::CompactBTreeExt;
use bm_core::memory::{
    build_long_term_current_recall_authority_with_verified_scope,
    build_long_term_historical_recall_authority, select_long_term_version_current,
    validate_long_term_scope_manifest_root, ConversationCatalogHead, ConversationKey,
    GovernedMemoryOwnerRef, GovernedOwnerRevisionRef, LongTermCurrentRecallAuthority,
    LongTermHistoricalRecallAuthority, LongTermMemoryControlRevision, LongTermMemoryEntry,
    LongTermMemoryHeadManifest, LongTermMemoryVersionMaterial, PremiseTypedSource,
    TranscriptTurnHeader, TranscriptTurnRecord, VerifiedPurgedCrossOwnerSuccessor,
};
use bm_core::skills::{AgentToolExperienceOwningScopeV1, RuntimeSkillOwningScope};
use bm_core::{Error, Result};
use serde::de::DeserializeOwned;

use crate::storage::schema::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE;
use crate::storage::types::Precondition;

use super::long_term::{MaterializedLongTermOwnerClosure, MaterializedRuntimeSkillScopeClosure};
use super::procedural::MaterializedAgentToolExperienceScopeClosure;
use super::{PERCEPTION_EPISODE_NAMESPACE, PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE};

#[derive(Clone)]
pub(crate) struct MaterializedArchiveCatalog {
    pub(crate) space: String,
    pub(crate) subject: String,
    pub(crate) channel: String,
    pub(crate) complete: bool,
    pub(crate) heads: Vec<ConversationCatalogHead>,
}

pub(crate) struct RecallReadJsonDoc {
    pub(crate) key: String,
    pub(crate) value: serde_json::Value,
}

#[derive(Clone, Default)]
pub(crate) struct RecallReadView {
    pub(super) archive_catalog: Option<MaterializedArchiveCatalog>,
    pub(super) json: BTreeMap<(String, String), Option<serde_json::Value>>,
    pub(super) blobs: BTreeMap<(String, String), Option<Vec<u8>>>,
    pub(super) long_term_owner_closures:
        BTreeMap<GovernedMemoryOwnerRef, MaterializedLongTermOwnerClosure>,
    pub(super) runtime_skill_scope_closures:
        BTreeMap<(String, RuntimeSkillOwningScope), MaterializedRuntimeSkillScopeClosure>,
    pub(super) agent_tool_experience_scope_closures: BTreeMap<
        (String, AgentToolExperienceOwningScopeV1),
        MaterializedAgentToolExperienceScopeClosure,
    >,
    pub(super) runtime_skill_premise_evidence: BTreeMap<GovernedOwnerRevisionRef, bool>,
    pub(super) runtime_skill_task_evidence:
        BTreeMap<(PremiseTypedSource, String), (String, String, String)>,
    pub(super) budget_deferred_graph_index_keys: BTreeSet<String>,
}

impl RecallReadView {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn from_context_parts(
        archive_catalog: Option<MaterializedArchiveCatalog>,
        json: BTreeMap<(String, String), Option<serde_json::Value>>,
        blobs: BTreeMap<(String, String), Option<Vec<u8>>>,
        long_term_owner_closures: BTreeMap<
            GovernedMemoryOwnerRef,
            MaterializedLongTermOwnerClosure,
        >,
        runtime_skill_scope_closures: BTreeMap<
            (String, RuntimeSkillOwningScope),
            MaterializedRuntimeSkillScopeClosure,
        >,
        agent_tool_experience_scope_closures: BTreeMap<
            (String, AgentToolExperienceOwningScopeV1),
            MaterializedAgentToolExperienceScopeClosure,
        >,
        runtime_skill_premise_evidence: BTreeMap<GovernedOwnerRevisionRef, bool>,
        runtime_skill_task_evidence: BTreeMap<
            (PremiseTypedSource, String),
            (String, String, String),
        >,
        budget_deferred_graph_index_keys: BTreeSet<String>,
    ) -> Self {
        Self {
            archive_catalog,
            json,
            blobs,
            long_term_owner_closures,
            runtime_skill_scope_closures,
            agent_tool_experience_scope_closures,
            runtime_skill_premise_evidence,
            runtime_skill_task_evidence,
            budget_deferred_graph_index_keys,
        }
    }

    pub(crate) fn is_graph_index_budget_deferred(&self, index_key: &str) -> bool {
        self.budget_deferred_graph_index_keys.contains(index_key)
    }

    /// CAS preconditions covering every cached JSON document observed in this read view.
    pub(crate) fn json_preconditions(&self) -> Vec<Precondition> {
        self.json
            .iter()
            .map(|((namespace, key), value)| match value {
                Some(expected) => Precondition::JsonExact {
                    namespace: namespace.clone(),
                    key: key.clone(),
                    expected: expected.clone(),
                },
                None => Precondition::JsonAbsent {
                    namespace: namespace.clone(),
                    key: key.clone(),
                },
            })
            .collect()
    }

    pub(crate) fn agent_tool_experience_scope(
        &self,
        memory_space_id: &str,
        owning_scope: &AgentToolExperienceOwningScopeV1,
    ) -> Option<&MaterializedAgentToolExperienceScopeClosure> {
        self.agent_tool_experience_scope_closures
            .get(&(memory_space_id.to_string(), owning_scope.clone()))
    }

    pub(crate) fn runtime_skill_scope(
        &self,
        memory_space_id: &str,
        owning_scope: &RuntimeSkillOwningScope,
    ) -> Option<&MaterializedRuntimeSkillScopeClosure> {
        self.runtime_skill_scope_closures
            .get(&(memory_space_id.to_string(), owning_scope.clone()))
    }

    pub(crate) fn runtime_skill_premise_evidence(
        &self,
        evidence_ref: &GovernedOwnerRevisionRef,
    ) -> Option<bool> {
        self.runtime_skill_premise_evidence
            .get(evidence_ref)
            .copied()
    }

    pub(crate) fn runtime_skill_task_evidence_present(
        &self,
        source: PremiseTypedSource,
        safe_ref: &str,
        memory_space_id: &str,
        channel_id: &str,
        chat_id: &str,
    ) -> Result<bool> {
        if !matches!(
            source,
            PremiseTypedSource::TaskRun | PremiseTypedSource::TaskLearning
        ) {
            return Err(Error::config(
                "recall_runtime_skill_task_evidence",
                "unsupported task evidence source",
            ));
        }
        Ok(self
            .runtime_skill_task_evidence
            .get(&(source, safe_ref.to_string()))
            .is_some_and(|binding| {
                binding
                    == &(
                        memory_space_id.to_string(),
                        channel_id.to_string(),
                        chat_id.to_string(),
                    )
            }))
    }

    pub(crate) fn long_term_owner_closure(
        &self,
        owner_ref: &GovernedMemoryOwnerRef,
    ) -> Option<&MaterializedLongTermOwnerClosure> {
        self.long_term_owner_closures.get(owner_ref)
    }

    pub(crate) fn current_long_term_projections(
        &self,
        max_retained_revisions_per_owner: usize,
    ) -> Result<BTreeMap<GovernedMemoryOwnerRef, Box<LongTermCurrentRecallAuthority>>> {
        let mut verified_roots = BTreeMap::new();
        self.long_term_owner_closures
            .iter()
            .map(|(owner_ref, closure)| {
                let root_key = (
                    Arc::as_ptr(&closure.scope_manifest) as usize,
                    closure.head.memory_space_id.as_str(),
                    closure.head.factual_owner_id.as_str(),
                );
                let verified_scope = match verified_roots.get(&root_key).copied() {
                    Some(verified) => verified,
                    None => {
                        let verified = validate_long_term_scope_manifest_root(
                            &closure.scope_manifest,
                            &closure.head.memory_space_id,
                            &closure.head.factual_owner_id,
                        )?;
                        verified_roots.insert(root_key, verified);
                        verified
                    }
                };
                let authority = build_long_term_current_recall_authority_with_verified_scope(
                    verified_scope,
                    &closure.head,
                    &closure.owner_materials,
                    &closure.dependency_heads,
                    &closure.dependency_materials,
                    &closure.control_revisions,
                    max_retained_revisions_per_owner,
                    &closure.purged_successors,
                )?;
                Ok((owner_ref.clone(), Box::new(authority)))
            })
            .try_collect_btree_map()
    }

    pub(crate) fn historical_long_term_authorities(
        &self,
        as_of_time: u64,
        max_retained_revisions_per_owner: usize,
        max_lineage_depth: usize,
        max_as_of_candidates: usize,
    ) -> Result<BTreeMap<GovernedMemoryOwnerRef, Box<LongTermHistoricalRecallAuthority>>> {
        if as_of_time == 0
            || max_retained_revisions_per_owner == 0
            || max_lineage_depth == 0
            || max_as_of_candidates == 0
        {
            return Err(Error::config(
                "governed_historical_recall",
                "as-of time and request-pinned historical budgets must be positive",
            ));
        }
        let Some(root) = self
            .long_term_owner_closures
            .values()
            .next()
            .map(|closure| closure.scope_manifest.clone())
        else {
            return Ok(BTreeMap::new());
        };
        let expected_owner_refs = root
            .head_bindings
            .iter()
            .map(|binding| binding.owner_ref.clone())
            .collect_btree_set();
        if expected_owner_refs.len() != root.head_bindings.len()
            || expected_owner_refs.len() > max_as_of_candidates
            || self.long_term_owner_closures.len() != expected_owner_refs.len()
            || self
                .long_term_owner_closures
                .iter()
                .any(|(owner_ref, closure)| {
                    !expected_owner_refs.contains(owner_ref) || closure.scope_manifest != root
                })
        {
            return Err(Error::config(
                "governed_historical_recall",
                "materialized owners differ from the exact pinned historical scope root",
            ));
        }
        let mut heads = BTreeMap::<GovernedMemoryOwnerRef, Box<LongTermMemoryHeadManifest>>::new();
        let mut materials =
            BTreeMap::<GovernedOwnerRevisionRef, Box<LongTermMemoryVersionMaterial>>::new();
        let mut control_revisions =
            BTreeMap::<GovernedOwnerRevisionRef, Box<LongTermMemoryControlRevision>>::new();
        let mut purged_successors =
            BTreeMap::<GovernedOwnerRevisionRef, Box<VerifiedPurgedCrossOwnerSuccessor>>::new();
        for closure in self.long_term_owner_closures.values() {
            for head in std::iter::once(closure.head.as_ref()).chain(&closure.dependency_heads) {
                insert_exact(
                    &mut heads,
                    head.owner_ref.clone(),
                    Box::new(head.clone()),
                    "historical head",
                )?;
            }
            for material in closure
                .owner_materials
                .iter()
                .chain(&closure.dependency_materials)
            {
                insert_exact(
                    &mut materials,
                    material.owner_revision_ref(),
                    Box::new(material.clone()),
                    "historical material",
                )?;
            }
            for revision in &closure.control_revisions {
                insert_exact(
                    &mut control_revisions,
                    revision.transition.predecessor.clone(),
                    Box::new(revision.clone()),
                    "historical control revision",
                )?;
            }
            for proof in &closure.purged_successors {
                insert_exact(
                    &mut purged_successors,
                    proof.predecessor().clone(),
                    Box::new(proof.clone()),
                    "historical purged cross-owner successor",
                )?;
            }
        }
        if heads.keys().cloned().collect_btree_set() != expected_owner_refs {
            return Err(Error::config(
                "governed_historical_recall",
                "historical head closure differs from the exact pinned scope root",
            ));
        }
        let heads = heads.into_values().map(|v| *v).collect::<Vec<_>>();
        let materials = materials.into_values().map(|v| *v).collect::<Vec<_>>();
        let control_revisions = control_revisions
            .into_values()
            .map(|v| *v)
            .collect::<Vec<_>>();
        let purged_successors = purged_successors
            .into_values()
            .map(|v| *v)
            .collect::<Vec<_>>();
        let mut authorities = BTreeMap::new();
        for owner_ref in expected_owner_refs {
            if let Some(authority) = build_long_term_historical_recall_authority(
                &root,
                &heads,
                &materials,
                &control_revisions,
                &owner_ref,
                as_of_time,
                max_retained_revisions_per_owner,
                max_lineage_depth,
                &purged_successors,
            )? {
                authorities.insert(owner_ref, Box::new(authority));
            }
        }
        if authorities.len() > max_as_of_candidates {
            return Err(Error::config(
                "governed_historical_recall",
                "historical authority count exceeds the request-pinned as-of candidate budget",
            ));
        }
        Ok(authorities)
    }

    pub(crate) fn json_value(&self, namespace: &str, key: &str) -> Option<&serde_json::Value> {
        self.json
            .get(&(namespace.to_string(), key.to_string()))
            .and_then(Option::as_ref)
    }

    pub(crate) fn json<T: DeserializeOwned>(
        &self,
        namespace: &str,
        key: &str,
    ) -> Result<Option<T>> {
        self.json_value(namespace, key)
            .cloned()
            .map(|value| {
                bm_core::compact_runtime::json::from_value(value).map_err(|error| {
                    Error::config(
                        "recall_read_view",
                        format!("invalid typed JSON at {namespace}/{key}: {error}"),
                    )
                })
            })
            .transpose()
    }

    pub(crate) fn json_docs<T: DeserializeOwned>(&self, namespace: &str) -> Result<Vec<T>> {
        self.json
            .iter()
            .filter_map(|((ns, _), value)| (ns == namespace).then_some(value.as_ref()).flatten())
            .cloned()
            .map(|value| {
                bm_core::compact_runtime::json::from_value(value)
                    .map_err(|error| Error::config("recall_read_view", error.to_string()))
            })
            .collect()
    }

    pub(crate) fn json_docs_by_keys(
        &self,
        namespace: &str,
        keys: &[String],
    ) -> Result<Vec<RecallReadJsonDoc>> {
        let mut seen = BTreeSet::new();
        Ok(keys
            .iter()
            .filter(|key| seen.insert((*key).clone()))
            .filter_map(|key| {
                self.json_value(namespace, key)
                    .cloned()
                    .map(|value| RecallReadJsonDoc {
                        key: key.clone(),
                        value,
                    })
            })
            .collect())
    }

    pub(crate) fn blob(&self, namespace: &str, key: &str) -> Option<&[u8]> {
        self.blobs
            .get(&(namespace.to_string(), key.to_string()))
            .and_then(Option::as_deref)
    }

    pub(crate) fn project_long_term_evidence_from_view(
        &self,
        entry: &LongTermMemoryEntry,
        changed: &[(TranscriptTurnRecord, TranscriptTurnRecord)],
    ) -> Result<LongTermMemoryEntry> {
        let mut available = BTreeSet::new();
        for source in &entry.transcript_sources {
            let Some(subject) = source.subject_id.as_deref() else {
                continue;
            };
            let key = ConversationKey::new(
                &source.memory_space_id,
                &source.channel_id,
                &source.conversation_id,
            )?;
            let physical_key =
                TranscriptTurnHeader::storage_key_for(&key, subject, &source.turn_id);
            let overlay = changed.iter().find(|(_, after)| {
                after.key == key && after.subject == subject && after.turn_id == source.turn_id
            });
            let is_available = match overlay {
                Some((_, after)) => {
                    source.is_available_for_fact(after, entry.subject_visibility.private_scope())
                }
                None => self
                    .json::<TranscriptTurnHeader>(
                        CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
                        &physical_key,
                    )?
                    .is_some_and(|header| {
                        source.is_available_for_fact_header(
                            &header,
                            entry.subject_visibility.private_scope(),
                        )
                    }),
            };
            if is_available {
                available.insert(source.display_citation());
            }
        }
        let projected = entry
            .project_transcript_evidence(|source| available.contains(&source.display_citation()));
        if projected.content.is_empty() {
            return Ok(projected);
        }
        for source in &entry.perception_sources {
            let key =
                crate::runtime::perception_store::episode_contract::perception_episode_storage_key(
                    &source.memory_space_id,
                    &source.subject_id,
                    &source.source,
                    &source.episode_id,
                )?;
            if self
                .json_value(PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE, &key)
                .is_some()
            {
                return Ok(projected.redact_perception_derived());
            }
            let valid = self
                .json_value(PERCEPTION_EPISODE_NAMESPACE, &key)
                .is_some_and(|doc| {
                    crate::runtime::soul_store::read_verify::decode_episode_source_identity(doc)
                        .ok()
                        .map(|(r, _, _)| r)
                        .as_ref()
                        == Some(source)
                });
            if !valid {
                return Ok(projected.redact_perception_derived());
            }
        }
        Ok(projected)
    }

    pub(super) fn current_long_term_entry_from_closure(
        &self,
        closure: &MaterializedLongTermOwnerClosure,
    ) -> Result<Option<LongTermMemoryEntry>> {
        if closure.head.terminal_transition_ref.is_some() {
            return Ok(None);
        }
        let materials = closure
            .owner_materials
            .iter()
            .chain(&closure.dependency_materials)
            .cloned()
            .collect::<Vec<_>>();
        let transitions = closure
            .control_revisions
            .iter()
            .map(|revision| revision.transition.clone())
            .collect::<Vec<_>>();
        let entry = select_long_term_version_current(
            &closure.head,
            &materials,
            &transitions,
            closure.owner_materials.len().max(1),
            &closure.purged_successors,
        )?
        .material
        .to_current_projection()
        .and_then(|entry| self.project_long_term_evidence_from_view(&entry, &[]))?;
        Ok(Some(entry))
    }

    pub(super) fn current_long_term_entries(&self) -> Result<Vec<LongTermMemoryEntry>> {
        self.long_term_owner_closures
            .values()
            .filter_map(|closure| {
                self.current_long_term_entry_from_closure(closure)
                    .transpose()
            })
            .collect()
    }

    pub(super) fn reject_write<T>(&self) -> Result<T> {
        Err(Error::config(
            "recall_read_view",
            "materialized recall view is immutable",
        ))
    }

    #[cfg(test)]
    pub(crate) fn from_test_json(
        json: BTreeMap<(String, String), Option<serde_json::Value>>,
    ) -> Self {
        Self {
            json,
            ..Self::default()
        }
    }
}

fn insert_exact<K, V>(
    values: &mut BTreeMap<K, V>,
    key: K,
    value: V,
    kind: &'static str,
) -> Result<()>
where
    K: Ord,
    V: PartialEq,
{
    if values.get(&key).is_some_and(|existing| existing != &value) {
        return Err(Error::config(
            "governed_historical_recall",
            format!("duplicate {kind} differs across the pinned closure"),
        ));
    }
    values.entry(key).or_insert(value);
    Ok(())
}
