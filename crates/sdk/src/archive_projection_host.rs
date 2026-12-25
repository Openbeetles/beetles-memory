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

#[derive(Default)]
pub(super) struct ArchiveEventDisclosure {
    removed_governed_owners: bool,
    removed_addresses: BTreeMap<String, BTreeSet<String>>,
}

impl ArchiveEventDisclosure {
    pub(super) fn permits(
        &self,
        event: &MemoryStoreEvent,
        policy: MemorySpacePrivateMaterialPolicy,
    ) -> bool {
        archive_event_is_disclosed(event, policy, self.removed_governed_owners)
            && (policy.includes_private()
                || !self
                    .removed_addresses
                    .get(&event.plane)
                    .is_some_and(|keys| keys.contains(&event.record_key)))
    }
}

pub(crate) fn archive_event_is_disclosed(
    event: &MemoryStoreEvent,
    policy: MemorySpacePrivateMaterialPolicy,
    removed_governed_owners: bool,
) -> bool {
    use store_internal::schema::ArchiveEventDisclosurePolicy;
    let classification = store_internal::classify_event_disclosure(event);
    match classification {
        ArchiveEventDisclosurePolicy::ProtectedLocalOnly
        | ArchiveEventDisclosurePolicy::ByMutationOperationKind => false,
        ArchiveEventDisclosurePolicy::PrivateArchiveOnly => policy.includes_private(),
        ArchiveEventDisclosurePolicy::PublicUnlessGovernedOwnerRemoved => {
            policy.includes_private()
                || (!removed_governed_owners && !is_private_snapshot_key(&event.record_key))
        }
        ArchiveEventDisclosurePolicy::PublicUnlessRemovedByAddress
        | ArchiveEventDisclosurePolicy::PublicAlways => {
            policy.includes_private() || !is_private_snapshot_key(&event.record_key)
        }
    }
}

#[cfg(feature = "sqlite-store")]
pub(crate) fn public_event_address_is_disclosed(
    plane: &str,
    key: &str,
    removed_governed_owners: bool,
) -> bool {
    use store_internal::schema::{
        lookup_blob_namespace_contract, lookup_json_namespace_contract,
        ArchiveEventDisclosurePolicy,
    };
    if is_private_snapshot_key(key) {
        return false;
    }
    if plane.is_empty() || plane == "runtime_lifecycle" {
        return true;
    }
    let policy = if let Some(contract) = lookup_json_namespace_contract(plane) {
        contract.event_disclosure_policy
    } else if let Some(contract) = lookup_blob_namespace_contract(plane) {
        contract.event_disclosure_policy
    } else {
        return false;
    };
    match policy {
        ArchiveEventDisclosurePolicy::ProtectedLocalOnly
        | ArchiveEventDisclosurePolicy::PrivateArchiveOnly => false,
        ArchiveEventDisclosurePolicy::ByMutationOperationKind
        | ArchiveEventDisclosurePolicy::PublicUnlessGovernedOwnerRemoved => {
            !removed_governed_owners
        }
        ArchiveEventDisclosurePolicy::PublicUnlessRemovedByAddress
        | ArchiveEventDisclosurePolicy::PublicAlways => true,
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
        let disclosure = ArchiveEventDisclosure::default();
        snapshot
            .events
            .retain(|event| disclosure.permits(event, private_material_policy));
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
    let transcript_blob_owners =
        store_internal::unified_transcript::scoped_transcript_blob_owners(&snapshot.json_docs)?;
    let expected_blobs = media_owners
        .len()
        .saturating_add(transcript_blob_owners.len());
    if expected_blobs != snapshot.blobs.len() {
        return Err(Error::config(
            "governed_scope_archive_root",
            "archive omits or adds an owned blob",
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
        if blob.namespace == store_internal::perception::PERCEPTION_MEDIA_NAMESPACE {
            let owner = media_owners.get(&blob.key).ok_or_else(|| {
                Error::config(
                    "governed_scope_archive_root",
                    "blob has no typed visual owner",
                )
            })?;
            if blob.value.len() != owner.byte_len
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
        } else if blob.namespace
            == store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE
        {
            let (byte_len, sha256) = transcript_blob_owners.get(&blob.key).ok_or_else(|| {
                Error::config(
                    "governed_scope_archive_root",
                    "blob has no typed transcript item owner",
                )
            })?;
            if !store_internal::unified_transcript::is_valid_transcript_blob_key(&blob.key)
                || blob.value.len() as u64 != *byte_len
                || format!("{:x}", <sha2::Sha256 as sha2::Digest>::digest(&blob.value)) != *sha256
            {
                return Err(Error::config(
                    "governed_scope_archive_root",
                    "transcript blob bytes differ from their typed item owner",
                ));
            }
        } else {
            return Err(Error::config(
                "governed_scope_archive_root",
                "blob namespace is not allowed in governed archive",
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

pub(super) fn project_subject_archive(
    snapshot: &mut StoreSnapshot,
    scope: &MemorySpaceScope,
    include_private: bool,
    include_visual_media: bool,
    capacity: StoreCapacityBudget,
    max_retained_long_term_revisions_per_owner: usize,
) -> Result<(usize, ArchiveEventDisclosure)> {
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

    store_internal::unified_transcript::scrub_open_v32_turns_from_snapshot(snapshot)?;

    // Ordinary archives retain only owned private transcript blobs (when include_private)
    // and typed visual media blobs (when include_visual_media); unowned blobs are dropped.
    snapshot.blobs.retain(|blob| {
        (include_visual_media
            && blob.namespace == store_internal::perception::PERCEPTION_MEDIA_NAMESPACE)
            || (include_private
                && blob.namespace
                    == store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE)
    });

    let removed_owners = if !include_private {
        redact_private_snapshot_entries(
            snapshot,
            scope,
            capacity.kv_max_entries,
            max_retained_long_term_revisions_per_owner,
        )?
    } else {
        ArchiveEventDisclosure::default()
    };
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
    Ok((
        privacy_redactions
            .unwrap_or(0)
            .saturating_add(procedural_redactions),
        removed_owners,
    ))
}

#[cfg(test)]
pub(super) fn project_memory_space_snapshot(
    snapshot: &mut StoreSnapshot,
    scope: &MemorySpaceScope,
    include_private: bool,
    include_visual_media: bool,
    capacity: StoreCapacityBudget,
    max_retained_long_term_revisions_per_owner: usize,
) -> Result<usize> {
    project_subject_archive(
        snapshot,
        scope,
        include_private,
        include_visual_media,
        capacity,
        max_retained_long_term_revisions_per_owner,
    )
    .map(|(count, _)| count)
}

pub(super) fn validate_public_procedural_archive_boundary(snapshot: &StoreSnapshot) -> Result<()> {
    snapshot
        .json_docs
        .iter()
        .try_for_each(validate_public_procedural_archive_doc)
}

pub(super) fn validate_public_procedural_archive_doc(
    doc: &store_internal::StoreSnapshotJsonDoc,
) -> Result<()> {
    if doc.namespace == "session" {
        return Err(Error::config(
            "memory_space_import",
            "unsupported session shadow in archive",
        ));
    }
    if store_internal::json_document_is_protected_owner(&doc.namespace, &doc.value)? {
        return Err(Error::config(
            "memory_space_import",
            "public archive cannot import protected owner or worker state",
        ));
    }
    if doc.namespace
        == crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE
    {
        let header: bm_core::memory::TranscriptTurnHeader =
            bm_core::compact_runtime::json::from_value(doc.value.clone()).map_err(|_| {
                Error::config("memory_space_import", "invalid transcript archive record")
            })?;
        if header.learning_evidence.is_some()
            || header.selection_receipt_id.is_some()
            || header
                .settled_summary
                .as_ref()
                .is_some_and(|summary| !summary.tool_observations.is_empty())
        {
            return Err(Error::config(
                "memory_space_import",
                "public archive cannot restore raw procedural evidence",
            ));
        }
    }
    Ok(())
}

pub(super) fn public_procedural_turn_header_projection(
    header: &bm_core::memory::TranscriptTurnHeader,
) -> bm_core::memory::TranscriptTurnHeader {
    let mut projected = header.clone();
    projected.learning_evidence = None;
    projected.selection_receipt_id = None;
    if let Some(summary) = &mut projected.settled_summary {
        summary.tool_observations.clear();
        if summary.delivery_status == bm_core::memory::MemoryTurnDeliveryStatus::Delivered
            && summary.message_refs.iter().all(|m| m.settlement.is_none())
        {
            summary.delivery_status = bm_core::memory::MemoryTurnDeliveryStatus::UserOnly;
        }
    }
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
        if doc.namespace
            != crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE
        {
            continue;
        }
        let header: bm_core::memory::TranscriptTurnHeader =
            bm_core::compact_runtime::json::from_value(doc.value.clone()).map_err(|_| {
                Error::config("memory_space_export", "invalid transcript archive record")
            })?;
        let projected = public_procedural_turn_header_projection(&header);
        if projected != header {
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
    // Empty owner lanes still participate in the archive. Inferring the
    // selection from surviving rows loses head/material namespaces when the
    // last record was deleted but its authoritative scope root remains.
    let namespaces = store_internal::schema::store_memory_space_archive_json_namespaces()
        .map(str::to_owned)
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
    if !expected_policy.includes_private() {
        if snapshot
            .json_docs
            .iter()
            .any(snapshot_doc_requires_private_export)
        {
            return Err(Error::config_code(
                "memory_space_import",
                "public_archive_contains_private_document",
            ));
        }
        if snapshot
            .blobs
            .iter()
            .any(|blob| is_private_snapshot_namespace(&blob.namespace))
        {
            return Err(Error::config_code(
                "memory_space_import",
                "public_archive_contains_private_blob",
            ));
        }
    }
    if snapshot
        .events
        .iter()
        .any(|event| !archive_event_is_disclosed(event, expected_policy, false))
    {
        return Err(Error::config_code(
            "memory_space_import",
            "event_outside_disclosure",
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
) -> Result<ArchiveEventDisclosure> {
    let governed_owners_before = governed_snapshot_owner_refs(snapshot)?;
    let removed_addresses = rebuild_projected_long_term_private_closure(
        snapshot,
        scope,
        max_scope_entries,
        max_retained_long_term_revisions_per_owner,
    )?;
    snapshot
        .json_docs
        .retain(|doc| !snapshot_doc_requires_private_export(doc));
    snapshot
        .blobs
        .retain(|blob| !is_private_snapshot_namespace(&blob.namespace));
    let governed_owners_after = governed_snapshot_owner_refs(snapshot)?;
    let governed_owner_removed = governed_owners_before != governed_owners_after;
    rebuild_projected_evidence_source_claim_closure(snapshot, scope, max_scope_entries)?;
    rebuild_projected_facet_closure(snapshot, scope, &governed_owners_after)?;
    if governed_owner_removed {
        rebuild_projected_graph_closure(snapshot, scope, &governed_owners_after)?;
    }
    let disclosure = ArchiveEventDisclosure {
        removed_governed_owners: governed_owner_removed,
        removed_addresses,
    };
    snapshot.events.retain(|event| {
        disclosure.permits(event, MemorySpacePrivateMaterialPolicy::ExcludePrivate)
    });
    rebuild_disclosed_recall_manifest_closure(snapshot)?;
    Ok(disclosure)
}

pub(super) fn rebuild_projected_long_term_private_closure(
    snapshot: &mut StoreSnapshot,
    scope: &MemorySpaceScope,
    max_scope_entries: usize,
    max_retained_revisions_per_owner: usize,
) -> Result<BTreeMap<String, BTreeSet<String>>> {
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
        return Ok(BTreeMap::new());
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

    let mut removed_addresses = BTreeMap::<String, BTreeSet<String>>::new();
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
            removed_addresses
                .entry(doc.namespace.clone())
                .or_default()
                .insert(doc.key.clone());
        }
    }
    snapshot.json_docs.retain(|doc| {
        !removed_addresses
            .get(&doc.namespace)
            .is_some_and(|keys| keys.contains(&doc.key))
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
    Ok(removed_addresses)
}

pub(super) fn disclosed_recall_manifest_document(
    doc: &StoreSnapshotJsonDoc,
    mut disclosed_entries: impl FnMut(
        &[store_internal::recall_index::RecallIndexAddress],
    )
        -> Result<Vec<store_internal::recall_index::RecallIndexAddress>>,
) -> Result<Option<serde_json::Value>> {
    use store_internal::recall_index::{
        decode_typed_recall_index, ActiveTaskRunByChatIndex, ArchiveRecallAddress,
        ContinuityCapsuleScopeIndex, ConversationRecallManifest, ConversationTranscriptAuxManifest,
        ConversationTranscriptPageIndex, TaskLearningByChatIndex,
        ACTIVE_TASK_RUN_BY_CHAT_INDEX_NAMESPACE, ARCHIVE_RECALL_ADDRESS_NAMESPACE,
        CONTINUITY_CAPSULE_SCOPE_INDEX_NAMESPACE, CONVERSATION_RECALL_MANIFEST_NAMESPACE,
        CONVERSATION_TRANSCRIPT_AUX_MANIFEST_NAMESPACE, CONVERSATION_TRANSCRIPT_PAGE_NAMESPACE,
        TASK_LEARNING_BY_CHAT_INDEX_NAMESPACE,
    };
    let value = match doc.namespace.as_str() {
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
        ARCHIVE_RECALL_ADDRESS_NAMESPACE => {
            let manifest =
                decode_typed_recall_index::<ArchiveRecallAddress>(&doc.key, doc.value.clone())?;
            let visible = disclosed_entries(&manifest.entries)?;
            if visible.is_empty() {
                return Ok(None);
            }
            bm_core::compact_runtime::json::to_value(
                manifest.with_entries(manifest.revision, visible)?,
            )
        }
        CONTINUITY_CAPSULE_SCOPE_INDEX_NAMESPACE => {
            let manifest = decode_typed_recall_index::<ContinuityCapsuleScopeIndex>(
                &doc.key,
                doc.value.clone(),
            )?;
            bm_core::compact_runtime::json::to_value(ContinuityCapsuleScopeIndex::build(
                manifest.revision,
                &manifest.memory_space_id,
                &manifest.mounted_subject_id,
                &manifest.scope_kind,
                &manifest.scope_id,
                disclosed_entries(&manifest.entries)?,
            )?)
        }
        ACTIVE_TASK_RUN_BY_CHAT_INDEX_NAMESPACE => {
            let manifest =
                decode_typed_recall_index::<ActiveTaskRunByChatIndex>(&doc.key, doc.value.clone())?;
            bm_core::compact_runtime::json::to_value(ActiveTaskRunByChatIndex::build(
                manifest.revision,
                &manifest.memory_space_id,
                &manifest.channel_id,
                &manifest.chat_id,
                disclosed_entries(&manifest.entries)?,
            )?)
        }
        TASK_LEARNING_BY_CHAT_INDEX_NAMESPACE => {
            let manifest =
                decode_typed_recall_index::<TaskLearningByChatIndex>(&doc.key, doc.value.clone())?;
            bm_core::compact_runtime::json::to_value(TaskLearningByChatIndex::build(
                manifest.revision,
                &manifest.memory_space_id,
                &manifest.channel_id,
                &manifest.chat_id,
                disclosed_entries(&manifest.entries)?,
            )?)
        }
        _ => return Ok(None),
    }
    .map_err(|error| Error::config("memory_space_export", error.to_string()))?;
    Ok(Some(value))
}

pub(super) fn rebuild_disclosed_recall_manifest_closure(
    snapshot: &mut StoreSnapshot,
) -> Result<()> {
    use sha2::{Digest, Sha256};
    use store_internal::recall_index::{
        RecallIndexAddress, RecallIndexAddressKind, ARCHIVE_RECALL_ADDRESS_NAMESPACE,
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

    let mut undisclosed_archive_owners = BTreeSet::new();
    for doc in &mut snapshot.json_docs {
        if let Some(value) = disclosed_recall_manifest_document(doc, &disclosed_entries)? {
            doc.value = value;
        } else if doc.namespace == ARCHIVE_RECALL_ADDRESS_NAMESPACE {
            undisclosed_archive_owners.insert(doc.key.clone());
        }
    }
    // Manifest entries and their exact scope bindings certify the same disclosed
    // bytes. Rebuilding only the entries would leave the original raw digest in
    // the binding and correctly fail immutable read/import closure validation.
    snapshot.json_docs.retain(|doc| {
        doc.namespace != ARCHIVE_RECALL_ADDRESS_NAMESPACE
            || !undisclosed_archive_owners.contains(&doc.key)
    });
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
    store_internal::schema::is_memory_graph_json_namespace(namespace)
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
                !archive_event_is_disclosed(
                    event,
                    MemorySpacePrivateMaterialPolicy::ExcludePrivate,
                    false,
                )
            })
            .count()
}

pub(super) fn snapshot_doc_requires_private_export(doc: &StoreSnapshotJsonDoc) -> bool {
    use store_internal::schema::{lookup_json_namespace_contract, StoreArchiveDocumentPolicy};
    if let Some(thick) = thick_snapshot_doc_requires_private_export(doc) {
        return thick;
    }
    if doc.namespace == store_internal::schema::LONG_TERM_VERSION_MATERIAL_NAMESPACE {
        return bm_core::compact_runtime::json::from_value::<
            bm_core::memory::LongTermMemoryVersionMaterial,
        >(doc.value.clone())
        .map(|owner| {
            !owner.privacy_class.projection_content_allowed()
                || !owner.governed_content.perception_sources.is_empty()
        })
        .unwrap_or(true);
    }
    match lookup_json_namespace_contract(&doc.namespace).map(|c| c.archive_document_policy) {
        Some(StoreArchiveDocumentPolicy::PublicClosure) => {
            snapshot_json_value_marks_private(&doc.value)
        }
        Some(StoreArchiveDocumentPolicy::ByMutationOperationKind) => {
            let kind = match doc.namespace.as_str() {
                bm_core::memory::MEMORY_MUTATION_RECEIPT_NAMESPACE => {
                    bm_core::compact_runtime::json::from_value::<
                        bm_core::memory::MemoryMutationReceipt,
                    >(doc.value.clone())
                    .ok()
                    .map(|r| r.identity.operation_kind())
                }
                bm_core::memory::MEMORY_MUTATION_AUDIT_NAMESPACE => {
                    bm_core::compact_runtime::json::from_value::<
                        bm_core::memory::MemoryMutationAuditRecord,
                    >(doc.value.clone())
                    .ok()
                    .map(|a| a.identity.operation_kind())
                }
                _ => None,
            };
            kind.is_none_or(|k| k.is_protected_owner() || k.is_private_archive_only())
        }
        Some(
            StoreArchiveDocumentPolicy::LocalProtected
            | StoreArchiveDocumentPolicy::LocalProtectedScopedRead
            | StoreArchiveDocumentPolicy::PrivateArchiveOnly
            | StoreArchiveDocumentPolicy::PerDocumentPrivacyClass,
        ) => true,
        None => snapshot_json_requires_private_export(&doc.namespace, &doc.value),
    }
}

fn snapshot_json_value_marks_private(value: &serde_json::Value) -> bool {
    value
        .get("privacy")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|privacy| {
            matches!(
                privacy,
                "private_garden" | "soul_private" | "operator_diagnostic"
            )
        })
}

pub(super) fn is_private_snapshot_namespace(namespace: &str) -> bool {
    snapshot_namespace_requires_private_export(namespace)
}

pub(super) fn is_private_snapshot_key(key: &str) -> bool {
    snapshot_key_requires_private_export(key)
}

#[cfg(test)]
#[path = "archive_projection_host/tests.rs"]
mod p7_6_memory_space_projection_tests;
