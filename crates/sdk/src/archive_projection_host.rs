use super::*;

pub(super) fn store_scoped_projection_scope(
    scope: &MemoryArchiveScope,
) -> Result<store_internal::StoreScopedProjectionScope> {
    match scope {
        MemoryArchiveScope::Subject {
            memory_space_id,
            mounted_subject_id,
        } => store_internal::StoreScopedProjectionScope::subject(
            memory_space_id.clone(),
            mounted_subject_id.clone(),
        ),
        MemoryArchiveScope::SharedProgram { memory_space_id } => {
            store_internal::StoreScopedProjectionScope::shared_program(memory_space_id.clone())
        }
    }
}

pub(super) fn project_shared_program_snapshot(
    snapshot: &mut StoreSnapshot,
    scope: &store_internal::StoreScopedProjectionScope,
    private_material_policy: MemorySpacePrivateMaterialPolicy,
) -> Result<usize> {
    let before = snapshot
        .json_docs
        .len()
        .saturating_add(snapshot.events.len());
    if !private_material_policy.includes_private() {
        snapshot
            .json_docs
            .retain(|doc| !snapshot_doc_requires_private_export(doc));
        snapshot.events.retain(|event| {
            !is_private_snapshot_namespace(&event.plane)
                && !is_private_snapshot_key(&event.record_key)
        });
    }
    store_internal::validate_scoped_projection_governed_closure(snapshot, scope)?;
    snapshot.schema_manifest.projection_scope =
        store_internal::schema::StoreProjectionScope::MemorySpace {
            memory_space_id: scope.memory_space_id.clone(),
            physical_owning_scope: scope.physical_owning_scope.clone(),
            includes_private: private_material_policy.includes_private(),
        };
    let after = snapshot
        .json_docs
        .len()
        .saturating_add(snapshot.events.len());
    Ok(before.saturating_sub(after))
}

#[inline(never)]
pub(super) fn governed_scope_archive_root_from_snapshot(
    snapshot: &StoreSnapshot,
    scope: MemoryArchiveScope,
    private_material_policy: MemorySpacePrivateMaterialPolicy,
) -> Result<GovernedScopeArchiveRootV2> {
    if !snapshot.blobs.is_empty() && !private_material_policy.includes_private() {
        return Err(Error::config(
            "governed_scope_archive_root",
            "visual media requires an explicit private archive",
        ));
    }
    let scoped = store_scoped_projection_scope(&scope)?;
    let media_owners = store_internal::scoped_visual_media_owners(&scoped, &snapshot.json_docs)?;
    if media_owners.len() != snapshot.blobs.len() {
        return Err(Error::config(
            "governed_scope_archive_root",
            "visual media archive omits or adds an owned blob",
        ));
    }
    let mut entries = Vec::with_capacity(
        snapshot
            .json_docs
            .len()
            .saturating_add(snapshot.events.len()),
    );
    for document in &snapshot.json_docs {
        entries.push(GovernedScopeArchiveEntry::json(
            &document.namespace,
            &document.key,
            &document.value,
        )?);
    }
    for event in &snapshot.events {
        entries.push(GovernedScopeArchiveEntry::event(
            &event.plane,
            &event.event_id,
            &bm_core::compact_runtime::json::to_value(event)
                .map_err(|error| Error::config("governed_scope_archive_root", error.to_string()))?,
        )?);
    }
    for blob in &snapshot.blobs {
        let owner = media_owners.get(&blob.key).ok_or_else(|| {
            Error::config(
                "governed_scope_archive_root",
                "blob has no typed visual owner",
            )
        })?;
        if blob.namespace != store_internal::perception::PERCEPTION_MEDIA_NAMESPACE
            || blob.value.len() != owner.byte_len
            || format!(
                "sha256:{:x}",
                <sha2::Sha256 as sha2::Digest>::digest(&blob.value)
            ) != owner.sha256
        {
            return Err(Error::config(
                "governed_scope_archive_root",
                "visual media bytes differ from their typed owner",
            ));
        }
        entries.push(GovernedScopeArchiveEntry::blob(
            &blob.namespace,
            &blob.key,
            &blob.value,
        )?);
    }
    GovernedScopeArchiveRootV2::build(scope, private_material_policy, entries)
}

pub(super) fn project_memory_space_snapshot(
    snapshot: &mut StoreSnapshot,
    scope: &MemorySpaceScope,
    include_private: bool,
    include_visual_media: bool,
    capacity: StoreCapacityBudget,
    max_retained_long_term_revisions_per_owner: usize,
) -> Result<usize> {
    let privacy_redactions = (!include_private).then(|| count_private_snapshot_entries(snapshot));

    validate_memory_space_projection_ownership(snapshot, scope, capacity)?;
    let store_scope = store_internal::StoreScopedProjectionScope::subject(
        scope.memory_space_id.clone(),
        scope.mounted_subject_id.clone(),
    )?;
    store_internal::validate_scoped_projection_governed_closure(snapshot, &store_scope)?;
    let procedural_redactions = redact_procedural_archive_evidence(snapshot)?;
    snapshot.events.retain(|event| {
        event.scope.memory_space_id == scope.memory_space_id
            && event.scope.subject_id == scope.mounted_subject_id
    });

    // Ordinary archives retain the governed semantic episode only. The explicit
    // media path carries typed visual blobs under the same scoped read fence.
    if !include_visual_media {
        snapshot.blobs.clear();
    }

    if !include_private {
        redact_private_snapshot_entries(
            snapshot,
            scope,
            capacity.kv_max_entries,
            max_retained_long_term_revisions_per_owner,
        )?;
    }
    // Historical episode authorization travels with an archive. A live source
    // grant belongs to the destination Store and must never travel with it.
    snapshot.json_docs.retain(|document| {
        document.namespace != store_internal::perception::PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE
    });
    store_internal::perception::rebuild_perception_archive_roots(snapshot)?;
    validate_projected_evidence_source_claim_closure(
        snapshot,
        &scope.memory_space_id,
        capacity.kv_max_entries,
    )?;
    store_internal::validate_scoped_projection_governed_closure(snapshot, &store_scope)?;
    snapshot.schema_manifest.projection_scope =
        store_internal::schema::StoreProjectionScope::MemorySpace {
            memory_space_id: scope.memory_space_id.clone(),
            physical_owning_scope: store_internal::StorePhysicalOwningScope::Subject {
                mounted_subject_id: scope.mounted_subject_id.clone(),
            },
            includes_private: include_private,
        };
    Ok(privacy_redactions
        .unwrap_or(0)
        .saturating_add(procedural_redactions))
}

pub(super) fn validate_public_procedural_archive_boundary(snapshot: &StoreSnapshot) -> Result<()> {
    for doc in &snapshot.json_docs {
        if store_internal::json_document_is_protected_owner(&doc.namespace, &doc.value)? {
            return Err(Error::config(
                "memory_space_import",
                "public archive cannot import protected owner or worker state",
            ));
        }
        if doc.namespace == "conversation_transcript" {
            let record: bm_core::memory::TranscriptTurnRecord =
                bm_core::compact_runtime::json::from_value(doc.value.clone()).map_err(|_| {
                    Error::config("memory_space_import", "invalid transcript archive record")
                })?;
            if record.learning_evidence.is_some() || !record.tool_observations.is_empty() {
                return Err(Error::config(
                    "memory_space_import",
                    "public archive cannot restore raw procedural evidence",
                ));
            }
        }
    }
    Ok(())
}

pub(super) fn public_procedural_transcript_projection(
    record: &bm_core::memory::TranscriptTurnRecord,
) -> bm_core::memory::TranscriptTurnRecord {
    let mut projected = record.clone();
    projected.learning_evidence = None;
    projected.tool_observations.clear();
    projected
}

pub(super) fn redact_procedural_archive_evidence(snapshot: &mut StoreSnapshot) -> Result<usize> {
    let before = snapshot.json_docs.len();
    let docs = std::mem::take(&mut snapshot.json_docs);
    for doc in docs {
        if !store_internal::json_document_is_protected_owner(&doc.namespace, &doc.value)? {
            snapshot.json_docs.push(doc);
        }
    }
    let mut redactions = before.saturating_sub(snapshot.json_docs.len());
    for doc in &mut snapshot.json_docs {
        if doc.namespace != "conversation_transcript" {
            continue;
        }
        let record: bm_core::memory::TranscriptTurnRecord =
            bm_core::compact_runtime::json::from_value(doc.value.clone()).map_err(|_| {
                Error::config("memory_space_export", "invalid transcript archive record")
            })?;
        let projected = public_procedural_transcript_projection(&record);
        if projected != record {
            // A public archive is a disclosed projection, not a raw backup of the
            // learning worker. Preserve chat identity/content without exporting
            // tool results or creating a replayable feedback authority.
            doc.value = bm_core::compact_runtime::json::to_value(projected)
                .map_err(|error| Error::config("memory_space_export", error.to_string()))?;
            redactions = redactions.saturating_add(1);
        }
    }
    if redactions != 0 {
        rebuild_disclosed_recall_manifest_closure(snapshot)?;
    }
    Ok(redactions)
}

pub(super) fn validate_memory_space_projection_ownership(
    snapshot: &StoreSnapshot,
    scope: &MemorySpaceScope,
    capacity: StoreCapacityBudget,
) -> Result<()> {
    let scoped_store_scope = store_internal::StoreScopedProjectionScope {
        memory_space_id: scope.memory_space_id.clone(),
        physical_owning_scope: store_internal::StorePhysicalOwningScope::Subject {
            mounted_subject_id: scope.mounted_subject_id.clone(),
        },
    };
    let docs = snapshot
        .json_docs
        .iter()
        .map(|doc| ((doc.namespace.clone(), doc.key.clone()), doc.value.clone()))
        .collect_btree_map();
    let namespaces = docs
        .keys()
        .map(|(namespace, _)| namespace.clone())
        .collect_btree_set()
        .into_iter()
        .collect::<Vec<_>>();
    let owned_addresses = store_internal::scoped_projection_json_addresses(
        &namespaces,
        &docs,
        &scoped_store_scope,
        capacity,
    )?;
    for doc in &snapshot.json_docs {
        let address = (doc.namespace.clone(), doc.key.clone());
        if !owned_addresses.contains(&address) {
            return Err(Error::config(
                "memory_space_export",
                format!(
                    "projection contains an unowned or cross-scope document: {}/{}",
                    doc.namespace, doc.key
                ),
            ));
        }
    }
    Ok(())
}

#[derive(Default)]
struct ProjectedEvidenceSourceClaimScope {
    owner_keys: Vec<String>,
    expected_claim_keys: Vec<String>,
    actual_claim_keys: Vec<String>,
    manifest: Option<store_internal::schema::GovernedEvidenceSourceClaimManifest>,
}

pub(super) fn validate_projected_evidence_source_claim_closure(
    snapshot: &StoreSnapshot,
    memory_space_id: &str,
    max_scope_entries: usize,
) -> Result<()> {
    let mut scopes = BTreeMap::<String, ProjectedEvidenceSourceClaimScope>::new();
    for doc in &snapshot.json_docs {
        if doc.namespace == GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE {
            let owner = bm_core::compact_runtime::json::from_value::<
                bm_core::memory::GovernedEvidenceDocument,
            >(doc.value.clone())
            .map_err(|error| Error::config("memory_space_export", error.to_string()))?;
            if owner.memory_space_id != memory_space_id || owner.physical_key != doc.key {
                return Err(Error::config(
                    "memory_space_export",
                    "evidence owner does not match projected memory-space identity",
                ));
            }
            let expected_claim =
                bm_core::memory::governed_evidence_source_ref_from_document(&owner)
                    .map_err(|error| Error::config("memory_space_export", format!("{error:?}")))?;
            let scope = scopes.entry(owner.mounted_subject_id.clone()).or_default();
            scope.owner_keys.push(owner.physical_key);
            scope.expected_claim_keys.push(expected_claim.physical_key);
        } else if doc.namespace == GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE {
            let claim = bm_core::compact_runtime::json::from_value::<
                bm_core::memory::GovernedEvidenceSourceRef,
            >(doc.value.clone())
            .map_err(|error| Error::config("memory_space_export", error.to_string()))?;
            if claim.memory_space_id != memory_space_id || claim.physical_key != doc.key {
                return Err(Error::config(
                    "memory_space_export",
                    "evidence source claim does not match projected memory-space identity",
                ));
            }
            scopes
                .entry(claim.mounted_subject_id)
                .or_default()
                .actual_claim_keys
                .push(claim.physical_key);
        } else if doc.namespace
            == store_internal::schema::GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE
        {
            let manifest = bm_core::compact_runtime::json::from_value::<
                store_internal::schema::GovernedEvidenceSourceClaimManifest,
            >(doc.value.clone())
            .map_err(|error| Error::config("memory_space_export", error.to_string()))?;
            if manifest.memory_space_id != memory_space_id || manifest.physical_key != doc.key {
                return Err(Error::config(
                    "memory_space_export",
                    "evidence claim manifest does not match projected memory-space identity",
                ));
            }
            let scope = scopes
                .entry(manifest.mounted_subject_id.clone())
                .or_default();
            if scope.manifest.replace(manifest).is_some() {
                return Err(Error::config(
                    "memory_space_export",
                    "duplicate evidence claim manifest for projected subject",
                ));
            }
        }
    }

    for (subject_id, scope) in scopes {
        let manifest = scope.manifest.as_ref().ok_or_else(|| {
            Error::config(
                "memory_space_export",
                "evidence source claim scope manifest is missing",
            )
        })?;
        let mut owner_keys = scope.owner_keys;
        let mut expected_claim_keys = scope.expected_claim_keys;
        let mut actual_claim_keys = scope.actual_claim_keys;
        owner_keys.compact_sort();
        expected_claim_keys.compact_sort();
        actual_claim_keys.compact_sort();
        if owner_keys != manifest.owner_keys
            || expected_claim_keys != manifest.claim_keys
            || actual_claim_keys != manifest.claim_keys
        {
            return Err(Error::config(
                "memory_space_export",
                "projected evidence owner/claim key index does not match typed manifest",
            ));
        }
        store_internal::schema::validate_governed_evidence_source_claim_scope_closure(
            Some(manifest),
            memory_space_id,
            &subject_id,
            manifest.owner_claim_bindings.clone(),
            max_scope_entries,
        )?;
    }
    Ok(())
}

pub(super) fn archive_memory_space_scope(
    snapshot: &StoreSnapshot,
) -> Option<MemorySpaceProjectionScope> {
    match &snapshot.schema_manifest.projection_scope {
        store_internal::schema::StoreProjectionScope::MemorySpace {
            memory_space_id,
            physical_owning_scope,
            includes_private,
        } => Some(MemorySpaceProjectionScope {
            scope: match physical_owning_scope {
                store_internal::StorePhysicalOwningScope::Subject { mounted_subject_id } => {
                    MemoryArchiveScope::Subject {
                        memory_space_id: memory_space_id.clone(),
                        mounted_subject_id: mounted_subject_id.clone(),
                    }
                }
                store_internal::StorePhysicalOwningScope::SharedProgram => {
                    MemoryArchiveScope::SharedProgram {
                        memory_space_id: memory_space_id.clone(),
                    }
                }
            },
            private_material_policy: if *includes_private {
                MemorySpacePrivateMaterialPolicy::IncludePrivate
            } else {
                MemorySpacePrivateMaterialPolicy::ExcludePrivate
            },
        }),
        store_internal::schema::StoreProjectionScope::FullStore => None,
    }
}

pub(super) fn ensure_archive_memory_space_identity(
    snapshot: &StoreSnapshot,
    expected_scope: &MemoryArchiveScope,
) -> Result<()> {
    match archive_memory_space_scope(snapshot) {
        Some(actual) if actual.scope == *expected_scope => Ok(()),
        Some(actual) => Err(Error::config(
            "memory_space_import",
            format!(
                "archive scope mismatch: archive={:?}, request={expected_scope:?}",
                actual.scope
            ),
        )),
        None => Err(Error::config(
            "memory_space_import",
            "archive is not a typed memory-space projection",
        )),
    }
}

pub(super) fn ensure_archive_memory_space_identity_and_policy(
    snapshot: &StoreSnapshot,
    expected_scope: &MemoryArchiveScope,
    expected_policy: MemorySpacePrivateMaterialPolicy,
) -> Result<()> {
    ensure_archive_memory_space_identity(snapshot, expected_scope)?;
    let actual = archive_memory_space_scope(snapshot).ok_or_else(|| {
        Error::config(
            "memory_space_import",
            "archive is not a typed memory-space projection",
        )
    })?;
    if actual.private_material_policy != expected_policy {
        return Err(Error::config(
            "memory_space_import",
            format!(
                "archive private-material policy mismatch: archive={:?}, expected={expected_policy:?}",
                actual.private_material_policy
            ),
        ));
    }
    Ok(())
}

#[inline(never)]
pub(super) fn redact_private_snapshot_entries(
    snapshot: &mut StoreSnapshot,
    scope: &MemorySpaceScope,
    max_scope_entries: usize,
    max_retained_long_term_revisions_per_owner: usize,
) -> Result<usize> {
    let before_entries = snapshot
        .json_docs
        .len()
        .saturating_add(snapshot.blobs.len())
        .saturating_add(snapshot.events.len());
    let governed_owners_before = governed_snapshot_owner_refs(snapshot)?;
    rebuild_projected_long_term_private_closure(
        snapshot,
        scope,
        max_scope_entries,
        max_retained_long_term_revisions_per_owner,
    )?;
    snapshot
        .json_docs
        .retain(|doc| !snapshot_doc_requires_private_export(doc));
    snapshot.json_docs.retain(|doc| {
        !matches!(
            doc.namespace.as_str(),
            store_internal::recall_index::CONVERSATION_RECALL_MANIFEST_NAMESPACE
                | store_internal::recall_index::CONVERSATION_TRANSCRIPT_PAGE_NAMESPACE
                | store_internal::recall_index::CONVERSATION_TRANSCRIPT_AUX_MANIFEST_NAMESPACE
        )
    });
    snapshot
        .blobs
        .retain(|blob| !is_private_snapshot_namespace(&blob.namespace));
    snapshot.events.retain(|event| {
        !is_private_snapshot_namespace(&event.plane)
            && !is_private_snapshot_key(event.record_key.as_str())
    });
    let governed_owners_after = governed_snapshot_owner_refs(snapshot)?;
    let governed_owner_removed = governed_owners_before != governed_owners_after;
    rebuild_projected_evidence_source_claim_closure(snapshot, scope, max_scope_entries)?;
    rebuild_projected_facet_closure(snapshot, scope, &governed_owners_after)?;
    if governed_owner_removed {
        rebuild_projected_graph_closure(snapshot, scope, &governed_owners_after)?;
        snapshot.events.retain(|event| {
            !is_governed_owner_or_derived_namespace(&event.plane)
                && !is_memory_graph_namespace(&event.plane)
        });
    }
    rebuild_disclosed_recall_manifest_closure(snapshot)?;
    let after_entries = snapshot
        .json_docs
        .len()
        .saturating_add(snapshot.blobs.len())
        .saturating_add(snapshot.events.len());
    Ok(before_entries.saturating_sub(after_entries))
}

pub(super) fn rebuild_projected_long_term_private_closure(
    snapshot: &mut StoreSnapshot,
    scope: &MemorySpaceScope,
    max_scope_entries: usize,
    max_retained_revisions_per_owner: usize,
) -> Result<()> {
    use bm_core::memory::{
        ControlEffectRef, LongTermMemoryControlAuditEvent, LongTermMemoryControlRevision,
        LongTermMemoryHeadManifest, LongTermMemoryTombstone, LongTermMemoryVersionMaterial,
        LongTermMemoryVersionScopeManifest, LongTermMemoryVersionTransitionBinding,
        LONG_TERM_CONTROL_AUDIT_NAMESPACE, LONG_TERM_CONTROL_REVISION_NAMESPACE,
        LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE, LONG_TERM_GOVERNANCE_POLICY_NAMESPACE,
    };
    use store_internal::schema::{
        control_plane_scope_manifest_key, ControlPlaneScopeEntry, ControlPlaneScopeManifest,
        CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE,
    };

    let materials = snapshot
        .json_docs
        .iter()
        .filter(|doc| doc.namespace == store_internal::schema::LONG_TERM_VERSION_MATERIAL_NAMESPACE)
        .map(|doc| {
            bm_core::compact_runtime::json::from_value::<LongTermMemoryVersionMaterial>(
                doc.value.clone(),
            )
            .map_err(|error| Error::config("memory_space_export", error.to_string()))
        })
        .collect::<Result<Vec<_>>>()?;
    let mut excluded_owners = materials
        .iter()
        .filter(|material| {
            !material.privacy_class.projection_content_allowed()
                || !material.governed_content.perception_sources.is_empty()
        })
        .map(|material| material.owner_ref.clone())
        .collect_btree_set();
    if excluded_owners.is_empty() {
        return Ok(());
    }

    let control_revisions = snapshot
        .json_docs
        .iter()
        .filter(|doc| doc.namespace == LONG_TERM_CONTROL_REVISION_NAMESPACE)
        .map(|doc| {
            let revision = bm_core::compact_runtime::json::from_value::<
                LongTermMemoryControlRevision,
            >(doc.value.clone())
            .map_err(|error| Error::config("memory_space_export", error.to_string()))?;
            Ok((doc.key.clone(), revision))
        })
        .collect::<Result<Vec<_>>>()?;
    loop {
        let mut expanded = excluded_owners.clone();
        for (_, revision) in &control_revisions {
            let predecessor = &revision.transition.predecessor.owner_ref;
            let successor = revision
                .transition
                .successor
                .as_ref()
                .map(|successor| &successor.owner_ref);
            if excluded_owners.contains(predecessor)
                || successor.is_some_and(|successor| excluded_owners.contains(successor))
            {
                expanded.insert(predecessor.clone());
                if let Some(successor) = successor {
                    expanded.insert(successor.clone());
                }
            }
        }
        if expanded == excluded_owners {
            break;
        }
        excluded_owners = expanded;
    }

    let original_root = snapshot
        .json_docs
        .iter()
        .filter(|doc| {
            doc.namespace == store_internal::schema::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE
        })
        .map(|doc| {
            bm_core::compact_runtime::json::from_value::<LongTermMemoryVersionScopeManifest>(
                doc.value.clone(),
            )
            .map_err(|error| Error::config("memory_space_export", error.to_string()))
        })
        .collect::<Result<Vec<_>>>()?;
    if original_root.len() != 1 {
        return Err(Error::config(
            "memory_space_export",
            "private long-term owner closure requires exactly one typed source root",
        ));
    }
    let original_root = &original_root[0];
    if original_root.memory_space_id != scope.memory_space_id
        || original_root.factual_owner_id != scope.memory_space_id
    {
        return Err(Error::config(
            "memory_space_export",
            "long-term source root is outside the exact archive scope",
        ));
    }

    let mut removed_addresses = BTreeSet::new();
    for doc in &snapshot.json_docs {
        let remove =
            match doc.namespace.as_str() {
                store_internal::schema::LONG_TERM_VERSION_MATERIAL_NAMESPACE => {
                    let material = bm_core::compact_runtime::json::from_value::<
                        LongTermMemoryVersionMaterial,
                    >(doc.value.clone())
                    .map_err(|error| Error::config("memory_space_export", error.to_string()))?;
                    excluded_owners.contains(&material.owner_ref)
                }
                store_internal::schema::LONG_TERM_HEAD_MANIFEST_NAMESPACE => {
                    let head = bm_core::compact_runtime::json::from_value::<
                        LongTermMemoryHeadManifest,
                    >(doc.value.clone())
                    .map_err(|error| Error::config("memory_space_export", error.to_string()))?;
                    excluded_owners.contains(&head.owner_ref)
                }
                LONG_TERM_CONTROL_REVISION_NAMESPACE => {
                    let revision = bm_core::compact_runtime::json::from_value::<
                        LongTermMemoryControlRevision,
                    >(doc.value.clone())
                    .map_err(|error| Error::config("memory_space_export", error.to_string()))?;
                    excluded_owners.contains(&revision.transition.predecessor.owner_ref)
                        || revision
                            .transition
                            .successor
                            .as_ref()
                            .is_some_and(|successor| excluded_owners.contains(&successor.owner_ref))
                }
                LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE => {
                    let tombstone = bm_core::compact_runtime::json::from_value::<
                        LongTermMemoryTombstone,
                    >(doc.value.clone())
                    .map_err(|error| Error::config("memory_space_export", error.to_string()))?;
                    excluded_owners
                        .iter()
                        .any(|owner| owner.owner_id == tombstone.record_id)
                }
                LONG_TERM_CONTROL_AUDIT_NAMESPACE => {
                    let audit = bm_core::compact_runtime::json::from_value::<
                        LongTermMemoryControlAuditEvent,
                    >(doc.value.clone())
                    .map_err(|error| Error::config("memory_space_export", error.to_string()))?;
                    audit.effects.iter().any(|effect| match effect {
                        ControlEffectRef::Revision { transition, .. } => {
                            excluded_owners.contains(&transition.predecessor.owner_ref)
                                || transition.successor.as_ref().is_some_and(|successor| {
                                    excluded_owners.contains(&successor.owner_ref)
                                })
                        }
                        ControlEffectRef::Tombstone { record_id, .. } => excluded_owners
                            .iter()
                            .any(|owner| owner.owner_id == *record_id),
                        ControlEffectRef::Policy { .. } => false,
                    })
                }
                _ => false,
            };
        if remove {
            removed_addresses.insert((doc.namespace.clone(), doc.key.clone()));
        }
    }
    snapshot
        .json_docs
        .retain(|doc| !removed_addresses.contains(&(doc.namespace.clone(), doc.key.clone())));
    snapshot.events.retain(|event| {
        !removed_addresses.contains(&(event.plane.clone(), event.record_key.clone()))
    });

    let heads = snapshot
        .json_docs
        .iter()
        .filter(|doc| doc.namespace == store_internal::schema::LONG_TERM_HEAD_MANIFEST_NAMESPACE)
        .map(|doc| {
            bm_core::compact_runtime::json::from_value::<LongTermMemoryHeadManifest>(
                doc.value.clone(),
            )
            .map_err(|error| Error::config("memory_space_export", error.to_string()))
        })
        .collect::<Result<Vec<_>>>()?;
    let materials = snapshot
        .json_docs
        .iter()
        .filter(|doc| doc.namespace == store_internal::schema::LONG_TERM_VERSION_MATERIAL_NAMESPACE)
        .map(|doc| {
            bm_core::compact_runtime::json::from_value::<LongTermMemoryVersionMaterial>(
                doc.value.clone(),
            )
            .map_err(|error| Error::config("memory_space_export", error.to_string()))
        })
        .collect::<Result<Vec<_>>>()?;
    let retained_control_revisions = snapshot
        .json_docs
        .iter()
        .filter(|doc| doc.namespace == LONG_TERM_CONTROL_REVISION_NAMESPACE)
        .map(|doc| {
            bm_core::compact_runtime::json::from_value::<LongTermMemoryControlRevision>(
                doc.value.clone(),
            )
            .map(|revision| (doc.key.clone(), revision))
            .map_err(|error| Error::config("memory_space_export", error.to_string()))
        })
        .try_collect_btree_map()?;
    let mut transitions = Vec::new();
    let mut transition_bindings = Vec::new();
    for binding in &original_root.transition_bindings {
        if excluded_owners.contains(&binding.predecessor.owner_ref) {
            continue;
        }
        let revision = retained_control_revisions
            .get(&binding.control_revision_physical_key)
            .ok_or_else(|| {
                Error::config(
                    "memory_space_export",
                    "retained long-term transition is missing its typed control revision",
                )
            })?;
        if revision.transition.predecessor != binding.predecessor
            || revision.content_digest != binding.control_revision_content_digest
        {
            return Err(Error::config(
                "memory_space_export",
                "retained long-term transition binding differs from its control revision",
            ));
        }
        transitions.push(revision.transition.clone());
        transition_bindings.push(LongTermMemoryVersionTransitionBinding::new(
            binding.predecessor.clone(),
            binding.control_revision_physical_key.clone(),
            binding.control_revision_content_digest.clone(),
        )?);
    }
    snapshot.json_docs.retain(|doc| {
        doc.namespace != store_internal::schema::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE
    });
    if !heads.is_empty() || !materials.is_empty() || !transitions.is_empty() {
        let root = LongTermMemoryVersionScopeManifest::build(
            &scope.memory_space_id,
            &scope.memory_space_id,
            original_root.manifest_revision,
            &heads,
            &materials,
            &transitions,
            &transition_bindings,
            max_retained_revisions_per_owner,
        )
        .map_err(|error| Error::config("memory_space_export", error.to_string()))?;
        push_projected_json(
            snapshot,
            store_internal::schema::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE,
            &root.physical_key.clone(),
            root,
        )?;
    }

    let control_manifest_key =
        control_plane_scope_manifest_key(&scope.memory_space_id, &scope.memory_space_id)?;
    let original_control_manifest = snapshot
        .json_docs
        .iter()
        .find(|doc| {
            doc.namespace == CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE
                && doc.key == control_manifest_key
        })
        .map(|doc| {
            bm_core::compact_runtime::json::from_value::<ControlPlaneScopeManifest>(
                doc.value.clone(),
            )
            .map_err(|error| Error::config("memory_space_export", error.to_string()))
        })
        .transpose()?;
    snapshot.json_docs.retain(|doc| {
        !(doc.namespace == CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE
            && doc.key == control_manifest_key)
    });
    let control_namespaces = bm_core::compact_runtime::btree_set([
        LONG_TERM_CONTROL_REVISION_NAMESPACE,
        LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
        LONG_TERM_GOVERNANCE_POLICY_NAMESPACE,
        LONG_TERM_CONTROL_AUDIT_NAMESPACE,
    ]);
    let control_entries = snapshot
        .json_docs
        .iter()
        .filter(|doc| control_namespaces.contains(doc.namespace.as_str()))
        .map(|doc| ControlPlaneScopeEntry::from_json(&doc.namespace, &doc.key, &doc.value))
        .collect::<Result<Vec<_>>>()?;
    if !control_entries.is_empty() {
        let revision = original_control_manifest
            .as_ref()
            .ok_or_else(|| {
                Error::config(
                    "memory_space_export",
                    "retained control documents require their typed source manifest",
                )
            })?
            .revision;
        let manifest = ControlPlaneScopeManifest::build(
            revision,
            &scope.memory_space_id,
            &scope.memory_space_id,
            control_entries,
            max_scope_entries,
        )?;
        push_projected_json(
            snapshot,
            CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE,
            &manifest.physical_key.clone(),
            manifest,
        )?;
    }
    Ok(())
}

pub(super) fn rebuild_disclosed_recall_manifest_closure(
    snapshot: &mut StoreSnapshot,
) -> Result<()> {
    use sha2::{Digest, Sha256};
    use store_internal::recall_index::{
        decode_typed_recall_index, ActiveTaskRunByChatIndex, ArchiveRecallManifest,
        ContinuityCapsuleScopeIndex, ConversationRecallManifest, ConversationTranscriptAuxManifest,
        ConversationTranscriptPageIndex, RecallIndexAddress, RecallIndexAddressKind,
        TaskLearningByChatIndex, ACTIVE_TASK_RUN_BY_CHAT_INDEX_NAMESPACE,
        ARCHIVE_RECALL_MANIFEST_NAMESPACE, CONTINUITY_CAPSULE_SCOPE_INDEX_NAMESPACE,
        CONVERSATION_RECALL_MANIFEST_NAMESPACE, CONVERSATION_TRANSCRIPT_AUX_MANIFEST_NAMESPACE,
        CONVERSATION_TRANSCRIPT_PAGE_NAMESPACE, TASK_LEARNING_BY_CHAT_INDEX_NAMESPACE,
    };
    use store_internal::schema::{RecallOwnerScopeBinding, RECALL_OWNER_SCOPE_BINDING_NAMESPACE};

    let json_values = snapshot
        .json_docs
        .iter()
        .map(|doc| ((doc.namespace.clone(), doc.key.clone()), doc.value.clone()))
        .collect_btree_map();
    let blob_values = snapshot
        .blobs
        .iter()
        .map(|blob| {
            (
                (blob.namespace.clone(), blob.key.clone()),
                blob.value.clone(),
            )
        })
        .collect_btree_map();
    let disclosed_entries = |entries: &[RecallIndexAddress]| -> Result<Vec<RecallIndexAddress>> {
        let mut rebuilt = Vec::with_capacity(entries.len());
        for entry in entries {
            let disclosed = match entry.kind {
                RecallIndexAddressKind::Json => json_values
                    .get(&(entry.namespace.clone(), entry.key.clone()))
                    .map(|value| {
                        RecallIndexAddress::json(
                            &entry.namespace,
                            &entry.key,
                            entry.revision,
                            entry.updated_at,
                            value,
                        )
                    }),
                RecallIndexAddressKind::Blob => blob_values
                    .get(&(entry.namespace.clone(), entry.key.clone()))
                    .map(|value| {
                        RecallIndexAddress::blob(
                            &entry.namespace,
                            &entry.key,
                            entry.revision,
                            entry.updated_at,
                            value,
                        )
                    }),
            };
            if let Some(disclosed) = disclosed {
                rebuilt.push(disclosed?);
            }
        }
        Ok(rebuilt)
    };

    for doc in &mut snapshot.json_docs {
        doc.value = match doc.namespace.as_str() {
            CONVERSATION_RECALL_MANIFEST_NAMESPACE => {
                let manifest = decode_typed_recall_index::<ConversationRecallManifest>(
                    &doc.key,
                    doc.value.clone(),
                )?;
                bm_core::compact_runtime::json::to_value(ConversationRecallManifest::build(
                    manifest.revision,
                    &manifest.memory_space_id,
                    &manifest.mounted_subject_id,
                    &manifest.channel_id,
                    &manifest.conversation_id,
                    manifest.turn_count,
                    manifest.last_sequence,
                )?)
            }
            CONVERSATION_TRANSCRIPT_PAGE_NAMESPACE => {
                let manifest = decode_typed_recall_index::<ConversationTranscriptPageIndex>(
                    &doc.key,
                    doc.value.clone(),
                )?;
                bm_core::compact_runtime::json::to_value(ConversationTranscriptPageIndex::build(
                    manifest.revision,
                    &manifest.memory_space_id,
                    &manifest.mounted_subject_id,
                    &manifest.channel_id,
                    &manifest.conversation_id,
                    &manifest.page_id,
                    disclosed_entries(&manifest.entries)?,
                )?)
            }
            CONVERSATION_TRANSCRIPT_AUX_MANIFEST_NAMESPACE => {
                let manifest = decode_typed_recall_index::<ConversationTranscriptAuxManifest>(
                    &doc.key,
                    doc.value.clone(),
                )?;
                bm_core::compact_runtime::json::to_value(ConversationTranscriptAuxManifest::build(
                    manifest.revision,
                    &manifest.memory_space_id,
                    &manifest.mounted_subject_id,
                    &manifest.channel_id,
                    &manifest.conversation_id,
                    &manifest.turn_id,
                    disclosed_entries(&manifest.entries)?,
                )?)
            }
            ARCHIVE_RECALL_MANIFEST_NAMESPACE => {
                let manifest = decode_typed_recall_index::<ArchiveRecallManifest>(
                    &doc.key,
                    doc.value.clone(),
                )?;
                bm_core::compact_runtime::json::to_value(ArchiveRecallManifest::build(
                    manifest.revision,
                    &manifest.memory_space_id,
                    &manifest.mounted_subject_id,
                    disclosed_entries(&manifest.entries)?,
                )?)
            }
            CONTINUITY_CAPSULE_SCOPE_INDEX_NAMESPACE => {
                let manifest = decode_typed_recall_index::<ContinuityCapsuleScopeIndex>(
                    &doc.key,
                    doc.value.clone(),
                )?;
                bm_core::compact_runtime::json::to_value(ContinuityCapsuleScopeIndex::build(
                    manifest.revision,
                    &manifest.memory_space_id,
                    &manifest.scope_kind,
                    &manifest.scope_id,
                    disclosed_entries(&manifest.entries)?,
                )?)
            }
            ACTIVE_TASK_RUN_BY_CHAT_INDEX_NAMESPACE => {
                let manifest = decode_typed_recall_index::<ActiveTaskRunByChatIndex>(
                    &doc.key,
                    doc.value.clone(),
                )?;
                bm_core::compact_runtime::json::to_value(ActiveTaskRunByChatIndex::build(
                    manifest.revision,
                    &manifest.memory_space_id,
                    &manifest.channel_id,
                    &manifest.chat_id,
                    disclosed_entries(&manifest.entries)?,
                )?)
            }
            TASK_LEARNING_BY_CHAT_INDEX_NAMESPACE => {
                let manifest = decode_typed_recall_index::<TaskLearningByChatIndex>(
                    &doc.key,
                    doc.value.clone(),
                )?;
                bm_core::compact_runtime::json::to_value(TaskLearningByChatIndex::build(
                    manifest.revision,
                    &manifest.memory_space_id,
                    &manifest.channel_id,
                    &manifest.chat_id,
                    disclosed_entries(&manifest.entries)?,
                )?)
            }
            _ => continue,
        }
        .map_err(|error| Error::config("memory_space_export", error.to_string()))?;
    }
    // Manifest entries and their exact scope bindings certify the same disclosed
    // bytes. Rebuilding only the entries would leave the original raw digest in
    // the binding and correctly fail immutable read/import closure validation.
    let mut removed_bindings = BTreeSet::new();
    for doc in &mut snapshot.json_docs {
        if doc.namespace != RECALL_OWNER_SCOPE_BINDING_NAMESPACE {
            continue;
        }
        let binding: RecallOwnerScopeBinding =
            bm_core::compact_runtime::json::from_value(doc.value.clone())
                .map_err(|error| Error::config("memory_space_export", error.to_string()))?;
        binding.validate()?;
        let address = (binding.owner_namespace.clone(), binding.owner_key.clone());
        let bytes = match binding.owner_kind.as_str() {
            "json" => json_values
                .get(&address)
                .map(bm_core::compact_runtime::json::to_vec)
                .transpose()
                .map_err(|error| Error::config("memory_space_export", error.to_string()))?,
            "blob" => blob_values.get(&address).cloned(),
            _ => {
                return Err(Error::config(
                    "memory_space_export",
                    "unknown disclosed recall owner kind",
                ))
            }
        };
        let Some(bytes) = bytes else {
            removed_bindings.insert(doc.key.clone());
            continue;
        };
        let disclosed = RecallOwnerScopeBinding::build(
            &binding.memory_space_id,
            &binding.mounted_subject_id,
            &binding.owner_kind,
            &binding.owner_namespace,
            &binding.owner_key,
            &format!("sha256:{:x}", Sha256::digest(bytes)),
        )?;
        doc.value = bm_core::compact_runtime::json::to_value(disclosed)
            .map_err(|error| Error::config("memory_space_export", error.to_string()))?;
    }
    snapshot.json_docs.retain(|doc| {
        doc.namespace != RECALL_OWNER_SCOPE_BINDING_NAMESPACE
            || !removed_bindings.contains(&doc.key)
    });
    Ok(())
}

pub(super) fn governed_snapshot_owner_refs(
    snapshot: &StoreSnapshot,
) -> Result<BTreeSet<bm_core::memory::GovernedMemoryOwnerRef>> {
    let mut owners = BTreeSet::new();
    for doc in &snapshot.json_docs {
        let owner_ref =
            if doc.namespace == store_internal::schema::LONG_TERM_VERSION_MATERIAL_NAMESPACE {
                let owner = bm_core::compact_runtime::json::from_value::<
                    bm_core::memory::LongTermMemoryVersionMaterial,
                >(doc.value.clone())
                .map_err(|error| Error::config("memory_space_export", error.to_string()))?;
                Some(owner.owner_ref)
            } else if doc.namespace == store_internal::schema::RUNTIME_SKILL_RECORD_NAMESPACE {
                let owner = bm_core::compact_runtime::json::from_value::<
                    bm_core::skills::RuntimeSkillOwnerRecord,
                >(doc.value.clone())
                .map_err(|error| Error::config("memory_space_export", error.to_string()))?;
                Some(owner.owner_ref)
            } else if doc.namespace == GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE {
                let owner = bm_core::compact_runtime::json::from_value::<
                    bm_core::memory::GovernedEvidenceDocument,
                >(doc.value.clone())
                .map_err(|error| Error::config("memory_space_export", error.to_string()))?;
                Some(bm_core::memory::GovernedMemoryOwnerRef::new(
                    bm_core::memory::GovernedMemoryOwnerPlane::EvidenceDocument,
                    owner.document_id,
                ))
            } else {
                None
            };
        if let Some(owner_ref) = owner_ref {
            owners.insert(owner_ref);
        }
    }
    Ok(owners)
}

pub(super) fn rebuild_projected_evidence_source_claim_closure(
    snapshot: &mut StoreSnapshot,
    scope: &MemorySpaceScope,
    max_scope_entries: usize,
) -> Result<()> {
    let owners = snapshot
        .json_docs
        .iter()
        .filter(|doc| doc.namespace == GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE)
        .map(|doc| {
            bm_core::compact_runtime::json::from_value::<bm_core::memory::GovernedEvidenceDocument>(
                doc.value.clone(),
            )
            .map_err(|error| Error::config("memory_space_export", error.to_string()))
        })
        .collect::<Result<Vec<_>>>()?;
    let mut claims = snapshot
        .json_docs
        .iter()
        .filter(|doc| doc.namespace == GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE)
        .map(|doc| {
            let claim = bm_core::compact_runtime::json::from_value::<
                bm_core::memory::GovernedEvidenceSourceRef,
            >(doc.value.clone())
            .map_err(|error| Error::config("memory_space_export", error.to_string()))?;
            if claim.physical_key != doc.key {
                return Err(Error::config(
                    "memory_space_export",
                    "evidence source claim physical key mismatch",
                ));
            }
            Ok((claim.physical_key.clone(), claim))
        })
        .try_collect_btree_map()?;
    let mut retained_claims = Vec::with_capacity(owners.len());
    let mut bindings = Vec::with_capacity(owners.len());
    for owner in &owners {
        if owner.memory_space_id != scope.memory_space_id
            || owner.mounted_subject_id != scope.mounted_subject_id
        {
            return Err(Error::config(
                "memory_space_export",
                "retained evidence owner is outside the projected scope",
            ));
        }
        let expected = bm_core::memory::governed_evidence_source_ref_from_document(owner)
            .map_err(|error| Error::config("memory_space_export", format!("{error:?}")))?;
        let claim = claims.remove(&expected.physical_key).ok_or_else(|| {
            Error::config(
                "memory_space_export",
                "retained evidence owner is missing its exact source claim",
            )
        })?;
        bm_core::memory::validate_governed_evidence_source_ref(owner, &claim)
            .map_err(|error| Error::config("memory_space_export", format!("{error:?}")))?;
        bindings.push(
            store_internal::GovernedEvidenceOwnerClaimBinding::from_document_claim(owner, &claim)?,
        );
        retained_claims.push(claim);
    }

    snapshot.json_docs.retain(|doc| {
        doc.namespace != GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE
            && doc.namespace != GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE
    });
    for claim in retained_claims {
        snapshot.json_docs.push(StoreSnapshotJsonDoc {
            namespace: GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE.to_string(),
            key: claim.physical_key.clone(),
            value: bm_core::compact_runtime::json::to_value(claim)
                .map_err(|error| Error::config("memory_space_export", error.to_string()))?,
        });
    }
    if !owners.is_empty() {
        let manifest = store_internal::GovernedEvidenceSourceClaimManifest::build(
            &scope.memory_space_id,
            &scope.mounted_subject_id,
            bindings,
            max_scope_entries,
        )?;
        snapshot.json_docs.push(StoreSnapshotJsonDoc {
            namespace: GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE.to_string(),
            key: manifest.physical_key.clone(),
            value: bm_core::compact_runtime::json::to_value(manifest)
                .map_err(|error| Error::config("memory_space_export", error.to_string()))?,
        });
    }
    Ok(())
}

pub(super) fn is_memory_graph_namespace(namespace: &str) -> bool {
    matches!(
        namespace,
        bm_core::memory::MEMORY_GRAPH_MANIFEST_NAMESPACE
            | bm_core::memory::MEMORY_GRAPH_REVISION_NAMESPACE
            | bm_core::memory::MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE
            | bm_core::memory::MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE
            | bm_core::memory::MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE
            | bm_core::memory::MEMORY_GRAPH_INDEX_NAMESPACE
            | bm_core::memory::MEMORY_GRAPH_NODE_NAMESPACE
            | bm_core::memory::MEMORY_GRAPH_EDGE_NAMESPACE
            | bm_core::memory::MEMORY_GRAPH_BACKLINK_NAMESPACE
    )
}

pub(super) fn is_governed_owner_or_derived_namespace(namespace: &str) -> bool {
    matches!(
        namespace,
        "long_term"
            | GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE
            | GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE
            | GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE
            | bm_core::memory::MEMORY_FACET_INDEX_NAMESPACE
            | bm_core::memory::MEMORY_FACET_POSTING_NAMESPACE
    )
}

pub(super) fn count_private_snapshot_entries(snapshot: &StoreSnapshot) -> usize {
    snapshot
        .json_docs
        .iter()
        .filter(|doc| snapshot_doc_requires_private_export(doc))
        .count()
        + snapshot
            .blobs
            .iter()
            .filter(|blob| is_private_snapshot_namespace(&blob.namespace))
            .count()
        + snapshot
            .events
            .iter()
            .filter(|event| {
                is_private_snapshot_namespace(&event.plane)
                    || is_private_snapshot_key(event.record_key.as_str())
            })
            .count()
}

pub(super) fn snapshot_doc_requires_private_export(doc: &StoreSnapshotJsonDoc) -> bool {
    match doc.namespace.as_str() {
        ns if thick_snapshot_doc_requires_private_export(doc).is_some() => {
            let _ = ns;
            thick_snapshot_doc_requires_private_export(doc).unwrap_or(true)
        }
        store_internal::schema::LONG_TERM_VERSION_MATERIAL_NAMESPACE => {
            bm_core::compact_runtime::json::from_value::<
                bm_core::memory::LongTermMemoryVersionMaterial,
            >(doc.value.clone())
            .map(|owner| !owner.privacy_class.projection_content_allowed())
            .unwrap_or(true)
        }
        store_internal::schema::RUNTIME_SKILL_RECORD_NAMESPACE => {
            bm_core::compact_runtime::json::from_value::<bm_core::skills::RuntimeSkillOwnerRecord>(
                doc.value.clone(),
            )
            .map(|owner| !owner.privacy_class.projection_content_allowed())
            .unwrap_or(true)
        }
        GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE
        | GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE
        | store_internal::schema::LONG_TERM_HEAD_MANIFEST_NAMESPACE
        | store_internal::schema::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE
        | store_internal::schema::RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE
        | bm_core::memory::MEMORY_FACET_POSTING_NAMESPACE
        | bm_core::memory::MEMORY_GRAPH_MANIFEST_NAMESPACE
        | bm_core::memory::MEMORY_GRAPH_REVISION_NAMESPACE
        | bm_core::memory::MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE
        | bm_core::memory::MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE
        | bm_core::memory::MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE
        | bm_core::memory::MEMORY_GRAPH_INDEX_NAMESPACE
        | bm_core::memory::MEMORY_GRAPH_NODE_NAMESPACE
        | bm_core::memory::MEMORY_GRAPH_EDGE_NAMESPACE
        | bm_core::memory::MEMORY_GRAPH_BACKLINK_NAMESPACE => false,
        _ => snapshot_json_requires_private_export(&doc.namespace, &doc.value),
    }
}

pub(super) fn is_private_snapshot_namespace(namespace: &str) -> bool {
    snapshot_namespace_requires_private_export(namespace)
}

pub(super) fn is_private_snapshot_key(key: &str) -> bool {
    snapshot_key_requires_private_export(key)
}

#[cfg(test)]
mod p7_6_memory_space_projection_tests {
    use super::*;

    #[test]
    fn public_archive_boundary_rejects_raw_observation_and_preserves_chat_when_disclosed() {
        use bm_core::memory::{
            CanonicalTurnDelta, ConversationKey, ConversationScope, MemoryTurnDeliveryStatus,
            MemoryTurnProtocol, MemoryTurnSource, ToolObservationDigest, TranscriptInputMessage,
            TranscriptTurnRecord,
        };
        let key = ConversationKey::new("space-a", "sdk", "conversation-a").unwrap();
        let record = TranscriptTurnRecord::from_delta(
            &key,
            1,
            &CanonicalTurnDelta {
                turn_id: "turn-a".into(),
                conversation: ConversationScope {
                    channel: "sdk".into(),
                    chat_id: "chat-a".into(),
                    conversation_id: Some("conversation-a".into()),
                },
                subject: "agent-a".into(),
                delivery_status: MemoryTurnDeliveryStatus::UserOnly,
                source: MemoryTurnSource {
                    ingress: bm_core::memory::IngressKind::User,
                    channel: "sdk".into(),
                    provider: None,
                    protocol: MemoryTurnProtocol::OllamaChat,
                    endpoint: None,
                    model_alias: None,
                    model_resolved: None,
                    request_id: None,
                    client_conversation_hint: None,
                },
                actor: None,
                input_messages: vec![TranscriptInputMessage::user("CHAT_POSITIVE")],
                assistant_messages: Vec::new(),
                tool_observations: vec![ToolObservationDigest {
                    observation_id: "RAW_OBSERVATION_ID".into(),
                    call_id: "RAW_CALL_ID".into(),
                    tool_name: "tool-a".into(),
                    summary: "RAW_TOOL_OUTPUT".into(),
                    external_content: false,
                }],
                external_content_used: false,
                candidate_ids: Vec::new(),
            },
            Vec::new(),
            100,
        )
        .unwrap();
        let mut snapshot = snapshot_with_docs();
        snapshot.json_docs = vec![StoreSnapshotJsonDoc {
            namespace: "conversation_transcript".into(),
            key: "synthetic-transcript".into(),
            value: bm_core::compact_runtime::json::to_value(record).unwrap(),
        }];
        assert!(validate_public_procedural_archive_boundary(&snapshot).is_err());
        assert_eq!(
            redact_procedural_archive_evidence(&mut snapshot).unwrap(),
            1
        );
        validate_public_procedural_archive_boundary(&snapshot).unwrap();
        let encoded = bm_core::compact_runtime::json::to_string(&snapshot.json_docs).unwrap();
        assert!(encoded.contains("CHAT_POSITIVE"));
        assert!(!encoded.contains("RAW_TOOL_OUTPUT"));
        assert!(!encoded.contains("RAW_OBSERVATION_ID"));
    }

    #[test]
    fn public_archive_boundary_rejects_worker_state_even_without_raw_transcript() {
        let mut snapshot = snapshot_with_docs();
        snapshot.json_docs = vec![StoreSnapshotJsonDoc {
            namespace: store_internal::schema::PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE.into(),
            key: "protected-worker-state".into(),
            value: serde_json::json!({}),
        }];
        assert!(validate_public_procedural_archive_boundary(&snapshot).is_err());
    }

    fn scope(space: &str, subject: &str) -> MemorySpaceScope {
        MemorySpaceScope {
            memory_space_id: space.to_string(),
            mounted_subject_id: subject.to_string(),
        }
    }

    fn projection_capacity() -> StoreCapacityBudget {
        let mut capacity = StoreCapacityBudget::full();
        capacity.kv_max_entries = 64;
        capacity
    }

    fn snapshot_with_docs() -> StoreSnapshot {
        StoreSnapshot::new(
            StoreSchemaManifest::new(
                StoreBackendKind::InMemory,
                ProfileId::DesktopMacosEmbeddedSdk,
                1,
            ),
            vec![
                StoreSnapshotJsonDoc {
                    namespace: "turn_ledger".to_string(),
                    key: "space-a-turn".to_string(),
                    value: serde_json::json!({
                        "memory_space_id": "space:a",
                        "subject_id": "subject:a",
                        "body": "space a"
                    }),
                },
                StoreSnapshotJsonDoc {
                    namespace: "turn_ledger".to_string(),
                    key: "space-b-turn".to_string(),
                    value: serde_json::json!({
                        "memory_space_id": "space:b",
                        "subject_id": "subject:b",
                        "body": "space b"
                    }),
                },
                StoreSnapshotJsonDoc {
                    namespace: "conversation_transcript".to_string(),
                    key: "space-a-private-transcript".to_string(),
                    value: serde_json::json!({
                        "memory_space_id": "space:a",
                        "subject_id": "subject:a",
                        "source_locator": "raw://must-not-leak",
                        "body": "raw evidence"
                    }),
                },
                StoreSnapshotJsonDoc {
                    namespace: "session".to_string(),
                    key: "unowned".to_string(),
                    value: serde_json::json!({"content": "legacy unowned"}),
                },
            ],
            vec![StoreSnapshotBlob {
                namespace: "memory".to_string(),
                key: "unowned-blob".to_string(),
                value: b"raw".to_vec(),
            }],
            Vec::new(),
        )
    }

    #[test]
    fn memory_space_projection_rejects_unowned_records_and_keeps_typed_owned_records() {
        let mut snapshot = snapshot_with_docs();
        let source_scope = scope("space:a", "subject:a");
        assert!(
            project_memory_space_snapshot(
                &mut snapshot,
                &source_scope,
                false,
                false,
                projection_capacity(),
                8,
            )
            .is_err(),
            "backend projection must fail closed instead of passing a mixed-scope snapshot"
        );
        let mut snapshot = snapshot_with_docs();
        snapshot.json_docs.retain(|doc| doc.key == "space-a-turn");
        let redactions = project_memory_space_snapshot(
            &mut snapshot,
            &source_scope,
            false,
            false,
            projection_capacity(),
            8,
        )
        .unwrap();

        assert_eq!(redactions, 0);
        assert_eq!(snapshot.json_docs.len(), 1);
        assert_eq!(snapshot.json_docs[0].key, "space-a-turn");
        assert!(snapshot.blobs.is_empty());
        assert_eq!(
            archive_memory_space_scope(&snapshot),
            Some(MemorySpaceProjectionScope {
                scope: MemoryArchiveScope::subject(
                    source_scope.memory_space_id,
                    source_scope.mounted_subject_id,
                )
                .unwrap(),
                private_material_policy: MemorySpacePrivateMaterialPolicy::ExcludePrivate,
            })
        );
    }

    #[test]
    fn memory_space_import_identity_is_exact_and_full_store_snapshots_are_rejected() {
        let mut projection = snapshot_with_docs();
        let source_scope = scope("space:a", "subject:a");
        projection.json_docs.retain(|doc| doc.key == "space-a-turn");
        project_memory_space_snapshot(
            &mut projection,
            &source_scope,
            false,
            false,
            projection_capacity(),
            8,
        )
        .unwrap();
        let source_archive_scope = MemoryArchiveScope::subject(
            source_scope.memory_space_id.clone(),
            source_scope.mounted_subject_id.clone(),
        )
        .unwrap();
        ensure_archive_memory_space_identity(&projection, &source_archive_scope).unwrap();
        assert!(ensure_archive_memory_space_identity(
            &projection,
            &MemoryArchiveScope::subject("space:a", "subject:b").unwrap(),
        )
        .is_err());

        let full_store = snapshot_with_docs();
        assert!(ensure_archive_memory_space_identity(&full_store, &source_archive_scope).is_err());
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    #[test]
    fn memory_space_import_rejects_old_and_unknown_archive_schema_before_write() {
        let profile = ProfileId::DesktopMacosEmbeddedSdk;
        let target = StorePlatform::open_in_memory(
            StoreBackendConfig::in_memory(profile).expect("in-memory target config"),
        )
        .expect("open in-memory target");
        let source_scope = scope("space:a", "subject:a");
        let mut projection = snapshot_with_docs();
        projection.json_docs.retain(|doc| doc.key == "space-a-turn");
        project_memory_space_snapshot(
            &mut projection,
            &source_scope,
            false,
            false,
            projection_capacity(),
            8,
        )
        .unwrap();
        let source_archive_scope = MemoryArchiveScope::subject(
            source_scope.memory_space_id.clone(),
            source_scope.mounted_subject_id.clone(),
        )
        .unwrap();
        let valid_root = governed_scope_archive_root_from_snapshot(
            &projection,
            source_archive_scope.clone(),
            MemorySpacePrivateMaterialPolicy::ExcludePrivate,
        )
        .unwrap();

        for rejected_schema in [
            "beetle_memory_store_schema_v3",
            "unknown_memory_store_schema_v999",
        ] {
            let mut rejected_projection = projection.clone();
            rejected_projection.schema_id = rejected_schema.to_string();
            rejected_projection.schema_manifest.schema_id = rejected_schema.to_string();
            let before = target
                .export_store_snapshot()
                .expect("snapshot before reject");
            let error = import_memory_space_from_platform_with_budget(
                &target,
                MemorySpaceImportRequest {
                    scope: source_archive_scope.clone(),
                    expected_private_material_policy:
                        MemorySpacePrivateMaterialPolicy::ExcludePrivate,
                    archive: MemorySpaceArchive::from_snapshot(
                        valid_root.clone(),
                        rejected_projection,
                    ),
                },
                None,
            )
            .expect_err("old or unknown migration archive schema must fail closed");
            assert_eq!(error.stage(), "store_snapshot_import");
            let after = target
                .export_store_snapshot()
                .expect("snapshot after reject");
            assert_eq!(after.state_fingerprint(), before.state_fingerprint());
            assert_eq!(after.event_fingerprint(), before.event_fingerprint());
        }
    }
}
