#![allow(dead_code, unused_imports)]
use std::collections::{BTreeMap, BTreeSet};

use bm_core::compact_runtime::{CompactBTreeExt, CompactSortExt};
use bm_core::memory::{
    build_long_term_historical_recall_authority, long_term_version_scope_manifest_key,
    scoped_governed_evidence_document_key, select_long_term_version_as_of,
    validate_governed_evidence_document, GovernedEvidenceDocument, GovernedMemoryOwnerRef,
    GovernedOwnerRevisionRef, LongTermHistoricalRecallAuthority, LongTermMemoryControlRevision,
    LongTermMemoryHeadManifest, LongTermMemoryVersionMaterial, LongTermMemoryVersionReadProjection,
    LongTermMemoryVersionScopeManifest, MemoryPrivacyClass,
};
use bm_core::skills::RuntimeSkillPremise;
use bm_core::{Error, Result};

use super::{
    insert_exact, validate_long_term_scope_root_shape, RecallImmutableReadContext, RecallReadView,
};

impl<'a> RecallImmutableReadContext<'a> {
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
            crate::store_internal::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE,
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
        )
    }
}

impl<'a> RecallImmutableReadContext<'a> {
    pub(crate) fn materialize_runtime_skill_premise_evidence(
        &mut self,
        memory_space_id: &str,
        mounted_subject_id: &str,
        viewer_incarnation: u64,
        max_evidence_reads_per_owner: usize,
    ) -> Result<()> {
        if max_evidence_reads_per_owner == 0 {
            return Err(Error::config(
                "recall_runtime_skill_premise_evidence",
                "premise evidence read budget must be positive",
            ));
        }
        let mut evidence_refs = BTreeSet::new();
        for closure in self.runtime_skill_scope_closures.values() {
            for owner in &closure.records {
                let mut owner_refs = BTreeSet::new();
                for requirement in &owner.intrinsic_contract.premises {
                    if let RuntimeSkillPremise::GovernedEnvironmentEvidence {
                        evidence_revision_ref,
                    } = &requirement.premise
                    {
                        owner_refs.insert(evidence_revision_ref.clone());
                    }
                    owner_refs.extend(requirement.governed_evidence_refs.iter().cloned());
                }
                if owner_refs.len() > max_evidence_reads_per_owner {
                    return Err(Error::config(
                        "recall_runtime_skill_premise_evidence",
                        "runtime skill premise evidence read budget exceeded before owner IO",
                    ));
                }
                evidence_refs.extend(owner_refs);
            }
        }
        let addresses = evidence_refs
            .iter()
            .map(|evidence_ref| {
                Ok((
                    super::super::GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.to_string(),
                    scoped_governed_evidence_document_key(
                        memory_space_id,
                        &evidence_ref.owner_ref.owner_id,
                    )?,
                ))
            })
            .collect::<Result<Vec<_>>>()?;
        self.read_json_values(&addresses)?;
        for (evidence_ref, (_, key)) in evidence_refs.into_iter().zip(addresses) {
            let present = match self.cached_json::<GovernedEvidenceDocument>(
                super::super::GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE,
                &key,
            )? {
                Some(document) => {
                    validate_governed_evidence_document(&document).map_err(|rejection| {
                        Error::config(
                            "recall_runtime_skill_premise_evidence",
                            format!("invalid governed evidence owner: {rejection:?}"),
                        )
                    })?;
                    document.memory_space_id == memory_space_id
                        && bm_core::memory::evidence_document_visible_to_subject(
                            document.scope,
                            document.privacy,
                            &document.mounted_subject_id,
                            document.owner_incarnation,
                            mounted_subject_id,
                            viewer_incarnation,
                        )
                        && document.document_id == evidence_ref.owner_ref.owner_id
                        && document.owner_revision == evidence_ref.owner_revision
                }
                None => false,
            };
            self.runtime_skill_premise_evidence
                .insert(evidence_ref, present);
        }
        Ok(())
    }
}

impl RecallReadView {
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
}
