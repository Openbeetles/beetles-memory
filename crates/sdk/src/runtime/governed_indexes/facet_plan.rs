use super::*;
#[allow(unused_imports)]
use bm_core::compact_runtime::CompactBTreeExt;

pub(crate) fn plan_governed_owner_facet_index_changes(
    store_platform: &dyn RuntimeKnownJsonRead,
    memory_space_id: &str,
    mut changes: BTreeMap<GovernedMemoryOwnerRef, Option<Box<MemoryFacetIndexDoc>>>,
    facet_scope_id: &str,
) -> Result<MemoryStoreMutationPlan> {
    if changes.is_empty() {
        return Ok(MemoryStoreMutationPlan::default());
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
    let previous_raw_docs =
        store_platform.read_known_json_docs(MEMORY_FACET_INDEX_NAMESPACE, &facet_keys)?;
    let previous_raw_by_key = previous_raw_docs
        .iter()
        .map(|doc| (doc.key.clone(), doc.value.clone()))
        .collect_btree_map();
    for key in &facet_keys {
        preconditions.push(json_precondition(
            MEMORY_FACET_INDEX_NAMESPACE,
            key,
            previous_raw_by_key.get(key).cloned(),
        ));
    }
    for owner_ref in changes
        .keys()
        .filter(|owner_ref| owner_ref.owner_plane == GovernedMemoryOwnerPlane::LongTerm)
    {
        let head_key = long_term_version_head_key(memory_space_id, memory_space_id, owner_ref)?;
        let head_value = store_platform
            .read_known_json_docs(
                crate::store_internal::LONG_TERM_HEAD_MANIFEST_NAMESPACE,
                std::slice::from_ref(&head_key),
            )?
            .into_iter()
            .next()
            .map(|doc| doc.value);
        preconditions.push(json_precondition(
            crate::store_internal::LONG_TERM_HEAD_MANIFEST_NAMESPACE,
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
        let material_value = store_platform
            .read_known_json_docs(
                crate::store_internal::LONG_TERM_VERSION_MATERIAL_NAMESPACE,
                std::slice::from_ref(&material_key),
            )?
            .into_iter()
            .next()
            .map(|doc| doc.value);
        preconditions.push(json_precondition(
            crate::store_internal::LONG_TERM_VERSION_MATERIAL_NAMESPACE,
            &material_key,
            material_value,
        ));
    }
    let previous_docs = previous_raw_docs
        .into_iter()
        .map(|doc| {
            bm_core::compact_runtime::json::from_value::<MemoryFacetIndexDoc>(doc.value)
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
    mutations.clear();
    for (owner_ref, doc) in &changes {
        let key = scoped_memory_facet_owner_storage_key(memory_space_id, facet_scope_id, owner_ref)
            .map_err(|error| Error::config("memory_facet_index_plan", error.to_string()))?;
        match doc {
            Some(doc) => mutations.push(StoreMutation::PutJson {
                namespace: MEMORY_FACET_INDEX_NAMESPACE.to_string(),
                key: key.clone(),
                value: bm_core::compact_runtime::json::to_value(doc)
                    .map_err(|error| Error::config("memory_facet_index_plan", error.to_string()))?,
                event_kind: MemoryStoreEventKind::MemoryWrite,
                plane: MEMORY_FACET_INDEX_NAMESPACE.to_string(),
                record_key: key,
            }),
            None => mutations.push(StoreMutation::DeleteJson {
                namespace: MEMORY_FACET_INDEX_NAMESPACE.to_string(),
                key: key.clone(),
                event_kind: MemoryStoreEventKind::MemoryDelete,
                plane: MEMORY_FACET_INDEX_NAMESPACE.to_string(),
                record_key: key,
            }),
        }
    }
    let subject_id = facet_scope_id.trim();
    let manifest_key = memory_facet_manifest_key(memory_space_id, subject_id)
        .map_err(|error| Error::config("memory_facet_manifest_plan", error.to_string()))?;
    let manifest_raw = store_platform
        .read_known_json_docs(
            MEMORY_FACET_POSTING_NAMESPACE,
            std::slice::from_ref(&manifest_key),
        )?
        .into_iter()
        .next();
    preconditions.push(json_precondition(
        MEMORY_FACET_POSTING_NAMESPACE,
        &manifest_key,
        manifest_raw.as_ref().map(|doc| doc.value.clone()),
    ));
    let mut manifest = manifest_raw
        .map(|doc| {
            bm_core::compact_runtime::json::from_value::<MemoryFacetIndexManifest>(doc.value)
                .map_err(|error| Error::config("memory_facet_manifest_plan", error.to_string()))
        })
        .transpose()?
        .unwrap_or(MemoryFacetIndexManifest {
            schema_version: bm_core::memory::MEMORY_FACET_SCHEMA_VERSION,
            memory_space_id: memory_space_id.to_string(),
            subject_id: subject_id.to_string(),
            owner_doc_count: 0,
            posting_doc_count: 0,
            revision: 0,
            owner_versions: Vec::new(),
            posting_revisions: Vec::new(),
        });
    if manifest.schema_version != bm_core::memory::MEMORY_FACET_SCHEMA_VERSION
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
    let posting_keys = affected_posting_keys.into_iter().collect::<Vec<_>>();
    let posting_raw_docs =
        store_platform.read_known_json_docs(MEMORY_FACET_POSTING_NAMESPACE, &posting_keys)?;
    let posting_raw_by_key = posting_raw_docs
        .iter()
        .map(|doc| (doc.key.clone(), doc.value.clone()))
        .collect_btree_map();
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
    let mut postings = posting_raw_docs
        .into_iter()
        .map(|doc| {
            bm_core::compact_runtime::json::from_value::<MemoryFacetPostingDoc>(doc.value)
                .map_err(|error| Error::config("memory_facet_posting_plan", error.to_string()))
                .and_then(|posting| {
                    let owner_versions = MemoryRuntime::memory_facet_owner_version_map(
                        &posting.owner_versions,
                        "memory_facet_posting_plan",
                    )?;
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
                    schema_version: bm_core::memory::MEMORY_FACET_SCHEMA_VERSION,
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
    let mut manifest_owner_versions = MemoryRuntime::memory_facet_owner_version_map(
        &manifest.owner_versions,
        "memory_facet_manifest_plan",
    )?;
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
    let mut manifest_posting_revisions =
        MemoryRuntime::memory_facet_posting_revision_map(&manifest.posting_revisions)?;
    for planning in postings.into_values() {
        let mut posting = planning.document;
        posting.owner_versions = planning.owner_versions.into_values().collect();
        let key = posting.posting_key.clone();
        manifest_posting_revisions.remove(&key);
        if posting.owner_versions.is_empty() {
            mutations.push(StoreMutation::DeleteJson {
                namespace: MEMORY_FACET_POSTING_NAMESPACE.to_string(),
                key: key.clone(),
                event_kind: MemoryStoreEventKind::MemoryDelete,
                plane: MEMORY_FACET_POSTING_NAMESPACE.to_string(),
                record_key: key,
            });
        } else {
            posting.revision = posting.revision.saturating_add(1).max(1);
            manifest_posting_revisions.insert(
                key.clone(),
                MemoryFacetPostingRevision {
                    posting_key: key.clone(),
                    revision: posting.revision,
                },
            );
            mutations.push(StoreMutation::PutJson {
                namespace: MEMORY_FACET_POSTING_NAMESPACE.to_string(),
                key: key.clone(),
                value: bm_core::compact_runtime::json::to_value(&posting).map_err(|error| {
                    Error::config("memory_facet_posting_plan", error.to_string())
                })?,
                event_kind: MemoryStoreEventKind::MemoryWrite,
                plane: MEMORY_FACET_POSTING_NAMESPACE.to_string(),
                record_key: key,
            });
        }
    }
    manifest.posting_revisions = manifest_posting_revisions.into_values().collect();
    manifest.owner_doc_count = manifest.owner_versions.len();
    manifest.posting_doc_count = manifest.posting_revisions.len();
    if manifest.owner_versions.is_empty() || manifest.posting_revisions.is_empty() {
        mutations.push(StoreMutation::DeleteJson {
            namespace: MEMORY_FACET_POSTING_NAMESPACE.to_string(),
            key: manifest_key.clone(),
            event_kind: MemoryStoreEventKind::MemoryDelete,
            plane: MEMORY_FACET_POSTING_NAMESPACE.to_string(),
            record_key: manifest_key,
        });
    } else {
        validate_memory_facet_manifest(memory_space_id, subject_id, &manifest)
            .map_err(|error| Error::config("memory_facet_manifest_plan", error.to_string()))?;
        mutations.push(StoreMutation::PutJson {
            namespace: MEMORY_FACET_POSTING_NAMESPACE.to_string(),
            key: manifest_key.clone(),
            value: bm_core::compact_runtime::json::to_value(&manifest)
                .map_err(|error| Error::config("memory_facet_manifest_plan", error.to_string()))?,
            event_kind: MemoryStoreEventKind::MemoryWrite,
            plane: MEMORY_FACET_POSTING_NAMESPACE.to_string(),
            record_key: manifest_key,
        });
    }
    for owner_ref in manifest
        .owner_versions
        .iter()
        .map(|owner| &owner.owner_ref)
        .filter(|owner_ref| !changes.contains_key(*owner_ref))
    {
        let facet_key =
            scoped_memory_facet_owner_storage_key(memory_space_id, facet_scope_id, owner_ref)
                .map_err(|error| Error::config("memory_facet_index_plan", error.to_string()))?;
        let facet_value = store_platform
            .read_known_json_docs(
                MEMORY_FACET_INDEX_NAMESPACE,
                std::slice::from_ref(&facet_key),
            )?
            .into_iter()
            .next()
            .map(|doc| doc.value);
        preconditions.push(json_precondition(
            MEMORY_FACET_INDEX_NAMESPACE,
            &facet_key,
            facet_value,
        ));
        if owner_ref.owner_plane != GovernedMemoryOwnerPlane::LongTerm {
            continue;
        }
        let head_key = long_term_version_head_key(memory_space_id, memory_space_id, owner_ref)?;
        let head_value = store_platform
            .read_known_json_docs(
                crate::store_internal::LONG_TERM_HEAD_MANIFEST_NAMESPACE,
                std::slice::from_ref(&head_key),
            )?
            .into_iter()
            .next()
            .map(|doc| doc.value);
        preconditions.push(json_precondition(
            crate::store_internal::LONG_TERM_HEAD_MANIFEST_NAMESPACE,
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
        let material_value = store_platform
            .read_known_json_docs(
                crate::store_internal::LONG_TERM_VERSION_MATERIAL_NAMESPACE,
                std::slice::from_ref(&material_key),
            )?
            .into_iter()
            .next()
            .map(|doc| doc.value);
        preconditions.push(json_precondition(
            crate::store_internal::LONG_TERM_VERSION_MATERIAL_NAMESPACE,
            &material_key,
            material_value,
        ));
    }
    let mut normalized_preconditions = Vec::new();
    merge_json_preconditions(&mut normalized_preconditions, preconditions)?;
    Ok(MemoryStoreMutationPlan {
        mutations,
        preconditions: normalized_preconditions,
        blob_preconditions: Vec::new(),
    })
}
