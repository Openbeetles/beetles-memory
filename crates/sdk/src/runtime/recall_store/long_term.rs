//! Long-term version closure, historical as-of selection, and RuntimeSkill scope materialization.

use std::collections::BTreeMap;
use std::sync::Arc;

use bm_core::compact_runtime::{CompactBTreeExt, CompactSortExt};
use bm_core::memory::{
    long_term_version_head_key, long_term_version_material_key,
    long_term_version_scope_manifest_key, scoped_long_term_control_storage_key,
    select_long_term_version_as_of, ConversationKey, GovernedMemoryOwnerRef,
    LongTermMemoryControlRevision, LongTermMemoryHeadManifest, LongTermMemoryTombstone,
    LongTermMemoryVersionHeadBinding, LongTermMemoryVersionMaterial,
    LongTermMemoryVersionReadProjection, LongTermMemoryVersionScopeManifest, TranscriptEvidenceRef,
    TranscriptTurnHeader, VerifiedPurgedCrossOwnerSuccessor, LONG_TERM_CONTROL_REVISION_NAMESPACE,
    LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
};
use bm_core::{Error, Result};

use crate::storage::config::budget_error;
use crate::storage::schema::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE;

use super::context::{validate_long_term_scope_root_shape, RecallReadContext};
use super::index::{
    ConversationRecallManifest, ConversationTranscriptPageIndex, RecallIndexAddress,
    TypedRecallIndex, CONVERSATION_TRANSCRIPT_PAGE_SIZE,
};
use super::{
    LONG_TERM_HEAD_MANIFEST_NAMESPACE, LONG_TERM_VERSION_MATERIAL_NAMESPACE,
    LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE,
};

#[derive(Clone, Debug)]
pub(crate) struct MaterializedLongTermOwnerClosure {
    pub(crate) scope_manifest: Arc<LongTermMemoryVersionScopeManifest>,
    pub(crate) head: Box<LongTermMemoryHeadManifest>,
    pub(crate) owner_materials: Vec<LongTermMemoryVersionMaterial>,
    pub(crate) dependency_heads: Vec<LongTermMemoryHeadManifest>,
    pub(crate) dependency_materials: Vec<LongTermMemoryVersionMaterial>,
    pub(crate) control_revisions: Vec<LongTermMemoryControlRevision>,
    pub(crate) purged_successors: Vec<VerifiedPurgedCrossOwnerSuccessor>,
}

pub(crate) use super::runtime_skills::{depends_on_feedback, MaterializedRuntimeSkillScopeClosure};

impl RecallReadContext<'_> {
    fn ensure_long_term_owner_join_budget(
        &self,
        owner_ref: &GovernedMemoryOwnerRef,
        max_distinct_owners: usize,
    ) -> Result<()> {
        if max_distinct_owners == 0
            || self.long_term_owner_closures.len() > max_distinct_owners
            || (!self.long_term_owner_closures.contains_key(owner_ref)
                && self.long_term_owner_closures.len() >= max_distinct_owners)
        {
            return Err(budget_error(
                "request-pinned validity join budget would be exceeded before owner IO",
            ));
        }
        Ok(())
    }

    #[inline(never)]
    pub(crate) fn materialize_long_term_owner_closure(
        &mut self,
        memory_space_id: &str,
        factual_owner_id: &str,
        owner_ref: &GovernedMemoryOwnerRef,
        max_retained_revisions_per_owner: usize,
        max_distinct_owners: usize,
    ) -> Result<Option<MaterializedLongTermOwnerClosure>> {
        if max_retained_revisions_per_owner == 0 {
            return Err(budget_error(
                "request-pinned retention limit must be positive",
            ));
        }
        self.ensure_long_term_owner_join_budget(owner_ref, max_distinct_owners)?;
        if let Some(closure) = self.long_term_owner_closures.get(owner_ref) {
            return Ok(Some(closure.clone()));
        }
        let root_key = long_term_version_scope_manifest_key(memory_space_id, factual_owner_id)?;
        let root = if let Some((pinned_space, pinned_owner, pinned_root)) =
            self.catalog_scope_root.as_ref()
        {
            if pinned_space != memory_space_id || pinned_owner != factual_owner_id {
                return Err(Error::config(
                    "long_term_catalog_read",
                    "owner closure differs from the pinned catalog scope",
                ));
            }
            pinned_root.clone()
        } else if let Some(cached_root) = self
            .long_term_scope_roots
            .get(&(memory_space_id.to_string(), factual_owner_id.to_string()))
        {
            cached_root.clone()
        } else {
            let loaded = self
                .read_json::<LongTermMemoryVersionScopeManifest>(
                    LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE,
                    &root_key,
                )?
                .map(|root| -> Result<Arc<LongTermMemoryVersionScopeManifest>> {
                    validate_long_term_scope_root_shape(
                        &root,
                        &root_key,
                        memory_space_id,
                        factual_owner_id,
                    )?;
                    Ok(Arc::new(root))
                })
                .transpose()?;
            self.long_term_scope_roots.insert(
                (memory_space_id.to_string(), factual_owner_id.to_string()),
                loaded.clone(),
            );
            loaded
        };
        let Some(root) = root else {
            return Ok(None);
        };
        let Some(head_binding) = root
            .head_bindings
            .binary_search_by(|binding| binding.owner_ref.cmp(owner_ref))
            .ok()
            .map(|index| &root.head_bindings[index])
        else {
            return Ok(None);
        };
        let expected_head_key =
            long_term_version_head_key(memory_space_id, factual_owner_id, owner_ref)?;
        if head_binding.head_physical_key != expected_head_key {
            return Err(Error::config(
                "recall_long_term_owner_closure",
                "scope root head binding address drift",
            ));
        }
        let head = self
            .read_json::<LongTermMemoryHeadManifest>(
                LONG_TERM_HEAD_MANIFEST_NAMESPACE,
                &head_binding.head_physical_key,
            )?
            .ok_or_else(|| {
                Error::config(
                    "recall_long_term_owner_closure",
                    "scope root head binding is missing its exact head",
                )
            })?;
        if LongTermMemoryVersionHeadBinding::from_head(&head)? != *head_binding
            || head.owner_ref != *owner_ref
            || head.memory_space_id != memory_space_id
            || head.factual_owner_id != factual_owner_id
        {
            return Err(Error::config(
                "recall_long_term_owner_closure",
                "long-term head identity, digest, or scope drift",
            ));
        }
        if head.retained_revision_digests.len() > max_retained_revisions_per_owner {
            return Err(budget_error(
                "retained revision count exceeds request budget",
            ));
        }

        let material_addresses = head
            .retained_revision_digests
            .iter()
            .map(|retained| {
                Ok((
                    LONG_TERM_VERSION_MATERIAL_NAMESPACE.to_string(),
                    long_term_version_material_key(
                        memory_space_id,
                        factual_owner_id,
                        owner_ref,
                        retained.owner_revision,
                    )?,
                ))
            })
            .collect::<Result<Vec<_>>>()?;
        let owner_materials = self
            .read_json_values(&material_addresses)?
            .into_iter()
            .map(|((_, key), value)| {
                value
                    .ok_or_else(|| {
                        Error::config(
                            "recall_long_term_owner_closure",
                            format!("retained long-term material is missing at {key}"),
                        )
                    })
                    .and_then(|value| {
                        bm_core::compact_runtime::json::from_value::<LongTermMemoryVersionMaterial>(
                            value,
                        )
                        .map_err(|error| {
                            Error::config(
                                "recall_long_term_owner_closure",
                                format!("invalid retained material at {key}: {error}"),
                            )
                        })
                    })
            })
            .collect::<Result<Vec<_>>>()?;
        let retained_by_revision = head
            .retained_revision_digests
            .iter()
            .map(|retained| (retained.owner_revision, retained.content_digest.as_str()))
            .collect_btree_map();
        if owner_materials.iter().any(|material| {
            !material.validate_contract().accepted
                || material.memory_space_id != memory_space_id
                || material.factual_owner_id != factual_owner_id
                || material.owner_ref != *owner_ref
                || retained_by_revision.get(&material.owner_revision).copied()
                    != Some(material.content_digest.as_str())
        }) {
            return Err(Error::config(
                "recall_long_term_owner_closure",
                "retained material identity, scope, or digest differs from the pinned head",
            ));
        }

        let expected_transition_refs = owner_materials
            .iter()
            .filter(|material| {
                material.owner_revision != head.current_revision
                    || head.terminal_transition_ref.as_ref() == Some(&material.owner_revision_ref())
            })
            .map(LongTermMemoryVersionMaterial::owner_revision_ref)
            .collect_btree_set();
        let transition_bindings = root
            .transition_bindings
            .iter()
            .filter(|binding| expected_transition_refs.contains(&binding.predecessor))
            .collect::<Vec<_>>();
        if transition_bindings.len() != expected_transition_refs.len() {
            return Err(Error::config(
                "recall_long_term_owner_closure",
                "retained owner transition closure is incomplete",
            ));
        }
        let control_addresses = transition_bindings
            .iter()
            .map(|binding| {
                (
                    LONG_TERM_CONTROL_REVISION_NAMESPACE.to_string(),
                    binding.control_revision_physical_key.clone(),
                )
            })
            .collect::<Vec<_>>();
        let control_revisions = self
            .read_json_values(&control_addresses)?
            .into_iter()
            .map(|((_, key), value)| {
                value
                    .ok_or_else(|| {
                        Error::config(
                            "recall_long_term_owner_closure",
                            format!("bound long-term control revision is missing at {key}"),
                        )
                    })
                    .and_then(|value| {
                        bm_core::compact_runtime::json::from_value::<LongTermMemoryControlRevision>(
                            value,
                        )
                        .map_err(|error| {
                            Error::config(
                                "recall_long_term_owner_closure",
                                format!("invalid long-term control revision at {key}: {error}"),
                            )
                        })
                    })
            })
            .collect::<Result<Vec<_>>>()?;
        let mut dependency_heads = BTreeMap::new();
        let mut dependency_materials = Vec::new();
        let mut purged_successors = Vec::new();
        for (binding, revision) in transition_bindings.iter().zip(&control_revisions) {
            revision.validate_contract()?;
            let canonical_control_key = scoped_long_term_control_storage_key(
                memory_space_id,
                LONG_TERM_CONTROL_REVISION_NAMESPACE,
                &revision.revision_id,
            )?;
            if binding.control_revision_physical_key != canonical_control_key
                || revision.memory_space_id != memory_space_id
                || revision.factual_owner_id != factual_owner_id
                || revision.transition.predecessor != binding.predecessor
                || revision.content_digest != binding.control_revision_content_digest
            {
                return Err(Error::config(
                    "recall_long_term_owner_closure",
                    "control transition scope, predecessor, or digest drift",
                ));
            }
            if let Some(successor) = revision.transition.successor.as_ref() {
                if owner_materials
                    .iter()
                    .all(|material| material.owner_revision_ref() != *successor)
                {
                    let successor_key = long_term_version_material_key(
                        memory_space_id,
                        factual_owner_id,
                        &successor.owner_ref,
                        successor.owner_revision,
                    )?;
                    let successor_head_key = long_term_version_head_key(
                        memory_space_id,
                        factual_owner_id,
                        &successor.owner_ref,
                    )?;
                    if let Some(successor_head_binding) = root
                        .head_bindings
                        .iter()
                        .find(|binding| binding.owner_ref == successor.owner_ref)
                    {
                        let successor_material = self
                            .read_json::<LongTermMemoryVersionMaterial>(
                                LONG_TERM_VERSION_MATERIAL_NAMESPACE,
                                &successor_key,
                            )?
                            .ok_or_else(|| {
                                Error::config(
                                    "recall_long_term_owner_closure",
                                    "cross-owner successor material is missing",
                                )
                            })?;
                        if successor_head_binding.head_physical_key != successor_head_key {
                            return Err(Error::config(
                                "recall_long_term_owner_closure",
                                "cross-owner successor head address drift",
                            ));
                        }
                        let successor_head = self
                            .read_json::<LongTermMemoryHeadManifest>(
                                LONG_TERM_HEAD_MANIFEST_NAMESPACE,
                                &successor_head_key,
                            )?
                            .ok_or_else(|| {
                                Error::config(
                                    "recall_long_term_owner_closure",
                                    "cross-owner successor head is missing",
                                )
                            })?;
                        dependency_heads
                            .insert(successor.owner_ref.clone(), Box::new(successor_head));
                        dependency_materials.push(successor_material);
                    } else {
                        if self
                            .read_json_value(
                                LONG_TERM_HEAD_MANIFEST_NAMESPACE,
                                &successor_head_key,
                            )?
                            .is_some()
                            || self
                                .read_json_value(
                                    LONG_TERM_VERSION_MATERIAL_NAMESPACE,
                                    &successor_key,
                                )?
                                .is_some()
                        {
                            return Err(Error::config(
                                "recall_long_term_owner_closure",
                                "purged cross-owner successor retains live head or material",
                            ));
                        }
                        let tombstone_key = scoped_long_term_control_storage_key(
                            memory_space_id,
                            LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
                            &successor.owner_ref.owner_id,
                        )?;
                        let tombstone = self
                            .read_json::<LongTermMemoryTombstone>(
                                LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
                                &tombstone_key,
                            )?
                            .ok_or_else(|| {
                                Error::config(
                                    "recall_long_term_owner_closure",
                                    "cross-owner successor material is missing",
                                )
                            })?;
                        tombstone.validate_contract()?;
                        let purged_addresses = tombstone
                            .purged_control_revision_ids
                            .iter()
                            .map(|rev_id| {
                                Ok((
                                    LONG_TERM_CONTROL_REVISION_NAMESPACE.to_string(),
                                    scoped_long_term_control_storage_key(
                                        memory_space_id,
                                        LONG_TERM_CONTROL_REVISION_NAMESPACE,
                                        rev_id,
                                    )?,
                                ))
                            })
                            .collect::<Result<Vec<_>>>()?;
                        let purged_revisions = self
                            .read_json_values(&purged_addresses)?
                            .into_iter()
                            .map(|((_, key), value)| {
                                value
                                    .ok_or_else(|| {
                                        Error::config(
                                            "recall_long_term_owner_closure",
                                            format!(
                                                "purged successor control revision is missing at {key}"
                                            ),
                                        )
                                    })
                                    .and_then(|value| {
                                        bm_core::compact_runtime::json::from_value::<
                                            LongTermMemoryControlRevision,
                                        >(value)
                                        .map_err(|error| {
                                            Error::config(
                                                "recall_long_term_owner_closure",
                                                format!(
                                                    "invalid purged successor control revision at {key}: {error}"
                                                ),
                                            )
                                        })
                                    })
                            })
                            .collect::<Result<Vec<_>>>()?;
                        let predecessor_material = owner_materials
                            .iter()
                            .find(|material| {
                                material.owner_revision_ref() == revision.transition.predecessor
                            })
                            .ok_or_else(|| {
                                Error::config(
                                    "recall_long_term_owner_closure",
                                    "control predecessor material is missing",
                                )
                            })?;
                        let proof = VerifiedPurgedCrossOwnerSuccessor::verify(
                            revision,
                            predecessor_material,
                            &tombstone,
                            &purged_revisions,
                        )?;
                        purged_successors.push(proof);
                    }
                }
            }
        }
        let all_materials = owner_materials
            .iter()
            .chain(&dependency_materials)
            .collect::<Vec<_>>();
        let purged_by_predecessor = purged_successors
            .iter()
            .map(|proof| (proof.predecessor().clone(), proof))
            .collect_btree_map();
        for revision in &control_revisions {
            let predecessor = all_materials
                .iter()
                .find(|material| material.owner_revision_ref() == revision.transition.predecessor)
                .copied()
                .ok_or_else(|| {
                    Error::config(
                        "recall_long_term_owner_closure",
                        "control predecessor material is missing",
                    )
                })?;
            let successor = revision
                .transition
                .successor
                .as_ref()
                .and_then(|successor| {
                    all_materials
                        .iter()
                        .find(|material| material.owner_revision_ref() == *successor)
                        .copied()
                });
            let purged = purged_by_predecessor
                .get(&revision.transition.predecessor)
                .copied();
            let digest_ok = match (successor, purged) {
                (Some(material), None) => {
                    revision.successor_material_digest.as_deref()
                        == Some(material.content_digest.as_str())
                }
                (None, Some(proof)) => proof.matches_control_revision(revision, predecessor),
                (None, None) => revision.successor_material_digest.is_none(),
                (Some(_), Some(_)) => false,
            };
            if revision.predecessor_material_digest != predecessor.content_digest
                || !digest_ok
                || !revision
                    .transition
                    .validate_contract_with_purged_successor(predecessor, successor, purged)
                    .accepted
            {
                return Err(Error::config(
                    "recall_long_term_owner_closure",
                    "control transition differs from its immutable material closure",
                ));
            }
        }
        for material in owner_materials.iter().chain(&dependency_materials) {
            for source in &material.governed_content.transcript_sources {
                self.materialize_long_term_transcript_source(source)?;
            }
        }
        let closure = MaterializedLongTermOwnerClosure {
            scope_manifest: root,
            head: Box::new(head),
            owner_materials,
            dependency_heads: dependency_heads.into_values().map(|v| *v).collect(),
            dependency_materials,
            control_revisions,
            purged_successors,
        };
        self.long_term_owner_closures
            .insert(owner_ref.clone(), closure.clone());
        Ok(Some(closure))
    }

    pub(crate) fn materialize_long_term_transcript_source(
        &mut self,
        source: &TranscriptEvidenceRef,
    ) -> Result<()> {
        let subject = source
            .subject_id
            .as_deref()
            .ok_or_else(|| Error::config("recall_source_closure", "source has no exact subject"))?;
        let key = ConversationKey::new(
            &source.memory_space_id,
            &source.channel_id,
            &source.conversation_id,
        )?;
        let physical_key = TranscriptTurnHeader::storage_key_for(&key, subject, &source.turn_id);
        let value = self
            .read_json_value(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &physical_key)?
            .ok_or_else(|| Error::config("recall_source_closure", "bound source is missing"))?;
        let header: TranscriptTurnHeader =
            bm_core::compact_runtime::json::from_value_ref(&value)
                .map_err(|error| Error::config("recall_source_closure", error.to_string()))?;
        if !header.turn_phase.is_settled()
            || header.key != key
            || header.mounted_subject_id != subject
            || header.turn_id != source.turn_id
            || header.turn_seq == 0
        {
            return Err(Error::config(
                "recall_source_closure",
                "bound source identity differs",
            ));
        }
        let head_key = ConversationRecallManifest::build(
            1,
            &key.memory_space_id,
            subject,
            &key.channel_id,
            &key.conversation_id,
            0,
            0,
        )?
        .physical_key;
        let head = self
            .read_typed_index::<ConversationRecallManifest>(&head_key)?
            .ok_or_else(|| Error::config("recall_source_closure", "source head is missing"))?;
        head.validate()?;
        let page_id = (header.turn_seq - 1)
            / u64::try_from(CONVERSATION_TRANSCRIPT_PAGE_SIZE).unwrap_or(u64::MAX);
        if header.turn_seq > head.last_sequence || page_id >= head.page_count {
            return Err(Error::config(
                "recall_source_closure",
                "source lies outside its head",
            ));
        }
        let page_key = ConversationTranscriptPageIndex::build(
            1,
            &key.memory_space_id,
            subject,
            &key.channel_id,
            &key.conversation_id,
            &format!("{page_id:020}"),
            std::iter::empty(),
        )?
        .physical_key;
        let page = self
            .read_typed_index::<ConversationTranscriptPageIndex>(&page_key)?
            .ok_or_else(|| Error::config("recall_source_closure", "source page is missing"))?;
        page.validate()?;
        let address = page
            .entries
            .iter()
            .find(|entry| {
                entry.namespace == CONVERSATION_TRANSCRIPT_TURN_NAMESPACE
                    && entry.key == physical_key
            })
            .ok_or_else(|| Error::config("recall_source_closure", "source page omits the owner"))?;
        let expected = RecallIndexAddress::json(
            CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
            &physical_key,
            address.revision,
            header.updated_at,
            &value,
        )?;
        if &expected != address {
            return Err(Error::config(
                "recall_source_closure",
                "source page digest differs",
            ));
        }
        Ok(())
    }

    pub(crate) fn materialize_long_term_historical_scope(
        &mut self,
        memory_space_id: &str,
        mounted_subject_id: &str,
        max_retained_revisions_per_owner: usize,
        max_distinct_owners: usize,
        max_as_of_candidates: usize,
    ) -> Result<bool> {
        if max_retained_revisions_per_owner == 0
            || max_distinct_owners == 0
            || max_as_of_candidates == 0
        {
            return Err(Error::config(
                "governed_historical_recall",
                "request-pinned retention, owner join, and as-of candidate budgets must be positive",
            ));
        }
        let root_key = long_term_version_scope_manifest_key(memory_space_id, mounted_subject_id)?;
        let Some(root) = self.read_json::<LongTermMemoryVersionScopeManifest>(
            LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE,
            &root_key,
        )?
        else {
            return Ok(false);
        };
        validate_long_term_scope_root_shape(&root, &root_key, memory_space_id, mounted_subject_id)?;
        let owner_count = root.head_bindings.len();
        if owner_count > max_as_of_candidates || owner_count > max_distinct_owners {
            return Err(Error::config(
                "governed_historical_recall",
                "pinned scope root exceeds the request-pinned owner or as-of candidate budget",
            ));
        }
        let root_owner_refs = root
            .head_bindings
            .iter()
            .map(|binding| binding.owner_ref.clone())
            .collect_btree_set();
        if root_owner_refs.len() != owner_count
            || self
                .long_term_owner_closures
                .iter()
                .any(|(owner_ref, closure)| {
                    !root_owner_refs.contains(owner_ref) || closure.scope_manifest.as_ref() != &root
                })
            || self
                .long_term_owner_closures
                .keys()
                .chain(root_owner_refs.iter())
                .cloned()
                .collect_btree_set()
                .len()
                > max_distinct_owners
        {
            return Err(Error::config(
                "governed_historical_recall",
                "cached owner closures differ from the exact pinned historical scope root",
            ));
        }
        let mut owner_refs = root_owner_refs.into_iter().collect::<Vec<_>>();
        owner_refs.compact_sort();
        for owner_ref in owner_refs {
            if self
                .materialize_long_term_owner_closure(
                    memory_space_id,
                    mounted_subject_id,
                    &owner_ref,
                    max_retained_revisions_per_owner,
                    max_distinct_owners,
                )?
                .is_none()
            {
                return Err(Error::config(
                    "governed_historical_recall",
                    "pinned historical scope root omitted a bound owner closure",
                ));
            }
        }
        Ok(true)
    }

    pub(crate) fn select_long_term_owner_as_of(
        &mut self,
        memory_space_id: &str,
        mounted_subject_id: &str,
        owner_ref: &GovernedMemoryOwnerRef,
        as_of_time: u64,
        max_retained_revisions_per_owner: usize,
        max_distinct_owners: usize,
    ) -> Result<Option<LongTermMemoryVersionReadProjection>> {
        let Some(closure) = self.materialize_long_term_owner_closure(
            memory_space_id,
            mounted_subject_id,
            owner_ref,
            max_retained_revisions_per_owner,
            max_distinct_owners,
        )?
        else {
            return Ok(None);
        };
        let materials = closure
            .owner_materials
            .iter()
            .chain(&closure.dependency_materials)
            .cloned()
            .collect::<Vec<_>>();
        select_long_term_version_as_of(
            &closure.head,
            &materials,
            &closure
                .control_revisions
                .iter()
                .map(|revision| revision.transition.clone())
                .collect::<Vec<_>>(),
            as_of_time,
            max_retained_revisions_per_owner,
            &closure.purged_successors,
        )
    }
}
