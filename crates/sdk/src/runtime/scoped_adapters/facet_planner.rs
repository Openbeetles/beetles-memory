//! Clean `StorageSnapshot`-backed Memory Facet index, posting, and manifest mutation planner.
//!
//! Single semantic owner replacing legacy `governed_indexes/facet_plan.rs` with zero legacy
//! store imports.

use std::collections::{BTreeMap, BTreeSet};

use bm_core::compact_runtime::CompactBTreeExt;
use bm_core::memory::{
    long_term_version_head_key, long_term_version_material_key, memory_facet_manifest_key,
    scoped_memory_facet_owner_storage_key, validate_memory_facet_manifest,
    GovernedMemoryOwnerPlane, GovernedMemoryOwnerRef, LongTermMemoryHeadManifest,
    MemoryFacetIndexDoc, MemoryFacetIndexManifest, MemoryFacetOwnerVersion, MemoryFacetPostingDoc,
    MemoryFacetPostingRevision, MemoryFacetStatus, MEMORY_FACET_INDEX_NAMESPACE,
    MEMORY_FACET_POSTING_NAMESPACE, MEMORY_FACET_SCHEMA_VERSION,
};
use bm_core::{Error, Result};
use serde_json::Value;

use crate::runtime::recall_store::{
    LONG_TERM_HEAD_MANIFEST_NAMESPACE, LONG_TERM_VERSION_MATERIAL_NAMESPACE,
};
use crate::runtime::soul_store::withdrawal::merge_json_preconditions;
use crate::storage::backend::StorageSnapshot;
use crate::storage::types::{Mutation, Precondition};

use super::capsule_store::ScopedOwnerMutationPlan;

fn json_precondition(namespace: &str, key: &str, before: Option<Value>) -> Precondition {
    match before {
        Some(expected) => Precondition::JsonExact {
            namespace: namespace.to_string(),
            key: key.to_string(),
            expected,
        },
        None => Precondition::JsonAbsent {
            namespace: namespace.to_string(),
            key: key.to_string(),
        },
    }
}

fn owner_version_map(
    versions: &[MemoryFacetOwnerVersion],
    stage: &'static str,
) -> Result<BTreeMap<GovernedMemoryOwnerRef, MemoryFacetOwnerVersion>> {
    let mut by_owner = BTreeMap::new();
    for version in versions {
        if by_owner
            .insert(version.owner_ref.clone(), version.clone())
            .is_some()
        {
            return Err(Error::config(stage, "memory_facet_owner_version_duplicate"));
        }
    }
    Ok(by_owner)
}

fn posting_revision_map(
    revisions: &[MemoryFacetPostingRevision],
) -> Result<BTreeMap<String, MemoryFacetPostingRevision>> {
    let mut by_posting = BTreeMap::new();
    for revision in revisions {
        if by_posting
            .insert(revision.posting_key.clone(), revision.clone())
            .is_some()
        {
            return Err(Error::config(
                "memory_facet_manifest_plan",
                "memory_facet_posting_revision_duplicate",
            ));
        }
    }
    Ok(by_posting)
}

/// Plans OCC-fenced `MemoryFacetIndexDoc`, `MemoryFacetPostingDoc`, and `MemoryFacetIndexManifest`
/// updates/deletes directly against a read-only `StorageSnapshot`.
pub(crate) fn plan_governed_owner_facet_index_changes_in_snapshot(
    snap: &dyn StorageSnapshot,
    memory_space_id: &str,
    mut changes: BTreeMap<GovernedMemoryOwnerRef, Option<Box<MemoryFacetIndexDoc>>>,
    facet_scope_id: &str,
) -> Result<ScopedOwnerMutationPlan> {
    if changes.is_empty() {
        return Ok(ScopedOwnerMutationPlan::default());
    }
    let mut mutations = Vec::new();
    let mut preconditions = Vec::new();

    let facet_keys = changes
        .keys()
        .map(|owner_ref| {
            scoped_memory_facet_owner_storage_key(memory_space_id, facet_scope_id, owner_ref)
                .map_err(|error| Error::config("memory_facet_index_plan", error.to_string()))
        })
        .collect::<Result<Vec<_>>>()?;

    let previous_raw_by_key = snap.get_json_batch(MEMORY_FACET_INDEX_NAMESPACE, &facet_keys)?;
    for key in &facet_keys {
        preconditions.push(json_precondition(
            MEMORY_FACET_INDEX_NAMESPACE,
            key,
            previous_raw_by_key.get(key).cloned(),
        ));
    }

    // Pin LongTerm head manifest and current version material for every LongTerm owner change.
    for owner_ref in changes
        .keys()
        .filter(|owner_ref| owner_ref.owner_plane == GovernedMemoryOwnerPlane::LongTerm)
    {
        let head_key = long_term_version_head_key(memory_space_id, memory_space_id, owner_ref)?;
        let head_value = snap.get_json(LONG_TERM_HEAD_MANIFEST_NAMESPACE, &head_key)?;
        preconditions.push(json_precondition(
            LONG_TERM_HEAD_MANIFEST_NAMESPACE,
            &head_key,
            head_value.clone(),
        ));
        let Some(head_value) = head_value else {
            continue;
        };
        let head =
            bm_core::compact_runtime::json::from_value::<LongTermMemoryHeadManifest>(head_value)
                .map_err(|error| Error::config("memory_facet_index_plan", error.to_string()))?;
        let material_key = long_term_version_material_key(
            memory_space_id,
            memory_space_id,
            owner_ref,
            head.current_revision,
        )?;
        let material_value = snap.get_json(LONG_TERM_VERSION_MATERIAL_NAMESPACE, &material_key)?;
        preconditions.push(json_precondition(
            LONG_TERM_VERSION_MATERIAL_NAMESPACE,
            &material_key,
            material_value,
        ));
    }

    let previous_docs = previous_raw_by_key
        .values()
        .cloned()
        .map(|raw| {
            bm_core::compact_runtime::json::from_value::<MemoryFacetIndexDoc>(raw)
                .map(|facet| (facet.owner_ref.clone(), Box::new(facet)))
                .map_err(|error| Error::config("memory_facet_posting_plan", error.to_string()))
        })
        .try_collect_btree_map()?;

    for (owner_ref, next) in &mut changes {
        if let Some(next) = next {
            next.facet_index_revision = previous_docs
                .get(owner_ref)
                .map(|previous| previous.facet_index_revision.saturating_add(1).max(1))
                .unwrap_or(1);
        }
    }

    for (owner_ref, doc) in &changes {
        let key = scoped_memory_facet_owner_storage_key(memory_space_id, facet_scope_id, owner_ref)
            .map_err(|error| Error::config("memory_facet_index_plan", error.to_string()))?;
        match doc {
            Some(doc) => mutations.push(Mutation::PutJson {
                namespace: MEMORY_FACET_INDEX_NAMESPACE.to_string(),
                key,
                value: bm_core::compact_runtime::json::to_value(doc)
                    .map_err(|error| Error::config("memory_facet_index_plan", error.to_string()))?,
            }),
            None => {
                if previous_raw_by_key.contains_key(&key) {
                    mutations.push(Mutation::DeleteJson {
                        namespace: MEMORY_FACET_INDEX_NAMESPACE.to_string(),
                        key,
                    });
                }
            }
        }
    }

    let subject_id = facet_scope_id.trim();
    let manifest_key = memory_facet_manifest_key(memory_space_id, subject_id)
        .map_err(|error| Error::config("memory_facet_manifest_plan", error.to_string()))?;
    let manifest_raw = snap.get_json(MEMORY_FACET_POSTING_NAMESPACE, &manifest_key)?;
    preconditions.push(json_precondition(
        MEMORY_FACET_POSTING_NAMESPACE,
        &manifest_key,
        manifest_raw.clone(),
    ));
    let manifest_existed = manifest_raw.is_some();
    let mut manifest = manifest_raw
        .map(|raw| {
            bm_core::compact_runtime::json::from_value::<MemoryFacetIndexManifest>(raw)
                .map_err(|error| Error::config("memory_facet_manifest_plan", error.to_string()))
        })
        .transpose()?
        .unwrap_or(MemoryFacetIndexManifest {
            schema_version: MEMORY_FACET_SCHEMA_VERSION,
            memory_space_id: memory_space_id.to_string(),
            subject_id: subject_id.to_string(),
            owner_doc_count: 0,
            posting_doc_count: 0,
            revision: 0,
            owner_versions: Vec::new(),
            posting_revisions: Vec::new(),
        });
    if manifest.schema_version != MEMORY_FACET_SCHEMA_VERSION
        || manifest.memory_space_id != memory_space_id
        || manifest.subject_id != subject_id
    {
        return Err(Error::config(
            "memory_facet_manifest_plan",
            "memory_facet_manifest_contract_mismatch",
        ));
    }

    let previous_manifest_revision = manifest.revision;
    let posting_keys_for = |doc: &MemoryFacetIndexDoc| -> Result<Vec<String>> {
        if !doc.privacy.projection_content_allowed()
            || doc.status != MemoryFacetStatus::Active
            || !doc.subject_ids.iter().any(|subject| subject == subject_id)
        {
            return Ok(Vec::new());
        }
        doc.posting_keys_for_subject(subject_id)
            .map_err(|error| Error::config("memory_facet_posting_plan", error.to_string()))
    };

    let mut affected_posting_keys = BTreeSet::new();
    for (owner_ref, next) in &changes {
        if let Some(previous) = previous_docs.get(owner_ref) {
            affected_posting_keys.extend(posting_keys_for(previous)?);
        }
        if let Some(next) = next {
            affected_posting_keys.extend(posting_keys_for(next)?);
        }
    }
    let posting_keys: Vec<String> = affected_posting_keys.into_iter().collect();
    let posting_raw_by_key = snap.get_json_batch(MEMORY_FACET_POSTING_NAMESPACE, &posting_keys)?;
    for key in &posting_keys {
        preconditions.push(json_precondition(
            MEMORY_FACET_POSTING_NAMESPACE,
            key,
            posting_raw_by_key.get(key).cloned(),
        ));
    }

    struct PlanningFacetPosting {
        document: MemoryFacetPostingDoc,
        owner_versions: BTreeMap<GovernedMemoryOwnerRef, MemoryFacetOwnerVersion>,
    }

    let mut postings = posting_raw_by_key
        .values()
        .cloned()
        .map(|raw| {
            bm_core::compact_runtime::json::from_value::<MemoryFacetPostingDoc>(raw)
                .map_err(|error| Error::config("memory_facet_posting_plan", error.to_string()))
                .and_then(|posting| {
                    let owner_versions =
                        owner_version_map(&posting.owner_versions, "memory_facet_posting_plan")?;
                    Ok((
                        posting.posting_key.clone(),
                        PlanningFacetPosting {
                            document: posting,
                            owner_versions,
                        },
                    ))
                })
        })
        .try_collect_btree_map()?;

    for posting_key in &posting_keys {
        postings
            .entry(posting_key.clone())
            .or_insert_with(|| PlanningFacetPosting {
                document: MemoryFacetPostingDoc {
                    schema_version: MEMORY_FACET_SCHEMA_VERSION,
                    memory_space_id: memory_space_id.to_string(),
                    subject_id: subject_id.to_string(),
                    posting_key: posting_key.clone(),
                    revision: 0,
                    owner_versions: Vec::new(),
                },
                owner_versions: BTreeMap::new(),
            });
    }

    for (owner_ref, next) in &changes {
        if let Some(previous) = previous_docs.get(owner_ref) {
            for posting_key in posting_keys_for(previous)? {
                if let Some(posting) = postings.get_mut(&posting_key) {
                    posting.owner_versions.remove(owner_ref);
                }
            }
        }
        if let Some(next) = next {
            for posting_key in posting_keys_for(next)? {
                if let Some(posting) = postings.get_mut(&posting_key) {
                    posting.owner_versions.insert(
                        owner_ref.clone(),
                        MemoryFacetOwnerVersion {
                            owner_ref: owner_ref.clone(),
                            owner_revision: next.owner_revision,
                            facet_index_revision: next.facet_index_revision,
                        },
                    );
                }
            }
        }
    }

    let mut manifest_owner_versions =
        owner_version_map(&manifest.owner_versions, "memory_facet_manifest_plan")?;
    for (owner_ref, next) in &changes {
        manifest_owner_versions.remove(owner_ref);
        if let Some(next) = next.as_ref().filter(|doc| {
            doc.privacy.projection_content_allowed()
                && doc.status == MemoryFacetStatus::Active
                && doc.subject_ids.iter().any(|subject| subject == subject_id)
        }) {
            manifest_owner_versions.insert(
                owner_ref.clone(),
                MemoryFacetOwnerVersion {
                    owner_ref: owner_ref.clone(),
                    owner_revision: next.owner_revision,
                    facet_index_revision: next.facet_index_revision,
                },
            );
        }
    }
    manifest.owner_versions = manifest_owner_versions.into_values().collect();
    manifest.revision = previous_manifest_revision.saturating_add(1).max(1);

    let mut manifest_posting_revisions = posting_revision_map(&manifest.posting_revisions)?;
    for planning in postings.into_values() {
        let mut posting = planning.document;
        posting.owner_versions = planning.owner_versions.into_values().collect();
        let key = posting.posting_key.clone();
        manifest_posting_revisions.remove(&key);
        if posting.owner_versions.is_empty() {
            if posting_raw_by_key.contains_key(&key) {
                mutations.push(Mutation::DeleteJson {
                    namespace: MEMORY_FACET_POSTING_NAMESPACE.to_string(),
                    key,
                });
            }
        } else {
            posting.revision = posting.revision.saturating_add(1).max(1);
            manifest_posting_revisions.insert(
                key.clone(),
                MemoryFacetPostingRevision {
                    posting_key: key.clone(),
                    revision: posting.revision,
                },
            );
            mutations.push(Mutation::PutJson {
                namespace: MEMORY_FACET_POSTING_NAMESPACE.to_string(),
                key,
                value: bm_core::compact_runtime::json::to_value(&posting).map_err(|error| {
                    Error::config("memory_facet_posting_plan", error.to_string())
                })?,
            });
        }
    }

    manifest.posting_revisions = manifest_posting_revisions.into_values().collect();
    manifest.owner_doc_count = manifest.owner_versions.len();
    manifest.posting_doc_count = manifest.posting_revisions.len();
    if manifest.owner_versions.is_empty() || manifest.posting_revisions.is_empty() {
        if manifest_existed {
            mutations.push(Mutation::DeleteJson {
                namespace: MEMORY_FACET_POSTING_NAMESPACE.to_string(),
                key: manifest_key,
            });
        }
    } else {
        validate_memory_facet_manifest(memory_space_id, subject_id, &manifest)
            .map_err(|error| Error::config("memory_facet_manifest_plan", error.to_string()))?;
        mutations.push(Mutation::PutJson {
            namespace: MEMORY_FACET_POSTING_NAMESPACE.to_string(),
            key: manifest_key,
            value: bm_core::compact_runtime::json::to_value(&manifest)
                .map_err(|error| Error::config("memory_facet_manifest_plan", error.to_string()))?,
        });
    }

    let mut normalized_preconditions = Vec::new();
    merge_json_preconditions(&mut normalized_preconditions, preconditions)?;
    Ok(ScopedOwnerMutationPlan {
        mutations,
        preconditions: normalized_preconditions,
    })
}
