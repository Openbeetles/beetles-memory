//! Point-in-time snapshot hydration & closure verification for Subject Soul reads.

use std::collections::{BTreeMap, BTreeSet};

use bm_core::memory::{
    CoreRevisionLedger, RelationshipSourceConstitutionV1, RelationshipSourceScopeManifestV1,
    SelfAuthoredCore, SubjectSoulGenerationTombstoneV1, SubjectSoulLifecycleErrorKey,
    SubjectSoulLifecycleHeadV1, SubjectSoulLifecycleStateV1, SubjectSoulOwnedDocumentV1,
    SubjectSoulReadOutcomeV1, SubjectSoulReadRequestV1, SubjectSoulReadSelectorV1,
    SubjectSoulReadViewV1, SubjectSoulRelationshipProjectionV1, SubjectSoulRevisionMaterialV1,
    SubjectSoulScopeManifestV1, SubjectSoulSourceReadAvailabilityV1,
    SubjectSoulTerminatedGenerationV1, SubjectSoulVerifiedSnapshotV1, TranscriptItemRecord,
    TranscriptTurnHeader, VerifiedSubjectSoulReadViewV1,
};
use serde_json::Value;

use crate::runtime::soul_store::keys::{
    subject_soul_generation_tombstone_key, subject_soul_revision_material_key,
    subject_soul_scope_key, subject_soul_source_address,
    SUBJECT_SOUL_GENERATION_TOMBSTONE_NAMESPACE, SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE,
    SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE, SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE,
    SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE, TURN_PERSONA_EVIDENCE_NAMESPACE,
};
use crate::runtime::soul_store::read::{
    decode_value, hydrate_relationship, SubjectSoulVerifiedStoreRead,
};
use crate::runtime::soul_store::read_verify::{
    validate_perception_soul_transcript_binding, verify_live_source, verify_manifest_entry,
    verify_turn_persona_evidence,
};
use crate::runtime::soul_store::{
    compute_snapshot_state_digest, deterministic_closure_certificate_digest,
    SubjectSoulStoreFailure,
};
use crate::storage::backend::StorageSnapshot;
use crate::storage::schema::{
    CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE, CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
};
use crate::storage::MemoryStorage;

pub(crate) fn read_subject_soul_in_snapshot(
    storage: &MemoryStorage,
    snap: &dyn StorageSnapshot,
    memory_space_id: &str,
    soul_id: &str,
    request: &SubjectSoulReadRequestV1,
    relationship_id: Option<&str>,
) -> std::result::Result<SubjectSoulVerifiedStoreRead, SubjectSoulStoreFailure> {
    let scope_key = subject_soul_scope_key(memory_space_id, &request.target_subject_id, soul_id)
        .map_err(SubjectSoulStoreFailure::from_store)?;
    let head_val = snap
        .get_json(SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE, &scope_key)
        .map_err(SubjectSoulStoreFailure::from_store)?;
    let manifest_val = snap
        .get_json(SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE, &scope_key)
        .map_err(SubjectSoulStoreFailure::from_store)?;
    let gen = snap
        .generation()
        .map_err(SubjectSoulStoreFailure::from_store)?;

    let mut closure_map: BTreeMap<(String, String), Value> = BTreeMap::new();
    let mut rel_sources: BTreeMap<String, Box<RelationshipSourceConstitutionV1>> = BTreeMap::new();
    let mut rel_manifests: BTreeMap<String, RelationshipSourceScopeManifestV1> = BTreeMap::new();

    match (head_val, manifest_val) {
        (None, None) => {
            if !matches!(request.selector, SubjectSoulReadSelectorV1::Current) {
                return Err(SubjectSoulStoreFailure::repair(
                    "exact Soul selector cannot read pristine absent Soul",
                ));
            }
            let extra = [
                SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE,
                SUBJECT_SOUL_GENERATION_TOMBSTONE_NAMESPACE,
                SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE,
            ];
            let str_eq = |v: &Value, f, e| v.get(f).and_then(Value::as_str) == Some(e);
            for ns in
                crate::runtime::soul_store::keys::subject_global_soul_namespaces().chain(extra)
            {
                let rows = snap
                    .list_json_prefix(ns, "")
                    .map_err(SubjectSoulStoreFailure::from_store)?;
                if rows.iter().any(|(k, v)| {
                    k.starts_with(&scope_key)
                        || (str_eq(v, "memory_space_id", memory_space_id)
                            && str_eq(v, "subject_id", &request.target_subject_id)
                            && str_eq(v, "soul_id", soul_id))
                }) {
                    return Err(SubjectSoulStoreFailure::repair(
                        "orphan subject soul document detected for unseeded owner",
                    ));
                }
            }
            if let Some(rid) = relationship_id {
                hydrate_relationship(
                    snap,
                    memory_space_id,
                    &request.target_subject_id,
                    rid,
                    false,
                    &mut closure_map,
                    &mut rel_sources,
                    &mut rel_manifests,
                )?;
            }
            let cert = deterministic_closure_certificate_digest(
                storage,
                memory_space_id,
                &request.target_subject_id,
                soul_id,
            );
            let digest = compute_snapshot_state_digest(gen, &closure_map);
            Ok(SubjectSoulVerifiedStoreRead {
                outcome: SubjectSoulReadOutcomeV1::ImplicitUnseeded {
                    memory_space_id: memory_space_id.to_string(),
                    subject_id: request.target_subject_id.clone(),
                    soul_id: soul_id.to_string(),
                    generation: 1,
                    closure_certificate_digest: cert,
                },
                head: None,
                manifest: None,
                selected_material: None,
                current_material: None,
                current_core: None,
                current_core_document: None,
                current_ledger: None,
                current_ledger_document: None,
                closure_documents: closure_map.into_iter().collect(),
                relationship_sources: rel_sources,
                relationship_source_manifests: rel_manifests,
                snapshot_state_digest: digest,
            })
        }
        (Some(_), None) | (None, Some(_)) => Err(SubjectSoulStoreFailure::repair(
            "Subject Soul head/manifest pair is incomplete",
        )),
        (Some(head_val), Some(manifest_val)) => hydrate_existing_soul(
            snap,
            memory_space_id,
            soul_id,
            request,
            relationship_id,
            &scope_key,
            head_val,
            manifest_val,
            gen,
            closure_map,
            rel_sources,
            rel_manifests,
        ),
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn hydrate_existing_soul(
    snap: &dyn StorageSnapshot,
    memory_space_id: &str,
    soul_id: &str,
    request: &SubjectSoulReadRequestV1,
    relationship_id: Option<&str>,
    scope_key: &str,
    head_val: Value,
    manifest_val: Value,
    gen: u64,
    mut closure_map: BTreeMap<(String, String), Value>,
    mut rel_sources: BTreeMap<String, Box<RelationshipSourceConstitutionV1>>,
    mut rel_manifests: BTreeMap<String, RelationshipSourceScopeManifestV1>,
) -> std::result::Result<SubjectSoulVerifiedStoreRead, SubjectSoulStoreFailure> {
    let head: SubjectSoulLifecycleHeadV1 = decode_value(&head_val)
        .map_err(|e| SubjectSoulStoreFailure::repair(format!("invalid Soul head: {e}")))?;
    let manifest: SubjectSoulScopeManifestV1 = decode_value(&manifest_val)
        .map_err(|e| SubjectSoulStoreFailure::repair(format!("invalid Soul manifest: {e}")))?;
    head.validate_contract()
        .map_err(SubjectSoulStoreFailure::contract)?;
    manifest
        .validate_contract()
        .map_err(SubjectSoulStoreFailure::contract)?;
    if head.memory_space_id != memory_space_id
        || head.subject_id != request.target_subject_id
        || head.soul_id != soul_id
        || manifest.memory_space_id != memory_space_id
        || manifest.subject_id != request.target_subject_id
        || manifest.soul_id != soul_id
        || head.scope_manifest_digest != manifest.closure_digest
    {
        return Err(SubjectSoulStoreFailure::repair(
            "Subject Soul head/manifest owner or digest mismatch",
        ));
    }
    closure_map.insert(
        (
            SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.to_string(),
            scope_key.to_string(),
        ),
        head_val,
    );
    closure_map.insert(
        (
            SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.to_string(),
            scope_key.to_string(),
        ),
        manifest_val,
    );

    let selected_material = match &request.selector {
        SubjectSoulReadSelectorV1::Current => match head.current_revision {
            Some(rev) => {
                let mat_key = subject_soul_revision_material_key(
                    memory_space_id,
                    &request.target_subject_id,
                    soul_id,
                    head.generation,
                    rev,
                )
                .map_err(SubjectSoulStoreFailure::from_store)?;
                let expected_digest = head.current_material_digest.as_deref().unwrap_or_default();
                let owned = manifest.entries.iter().any(|e| {
                    e.namespace == SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE
                        && e.physical_key == mat_key
                        && e.content_digest == expected_digest
                }) || head.retained_revision_refs.contains(&mat_key);
                if !owned {
                    return Err(SubjectSoulStoreFailure::repair(
                        "current Soul material is outside the exact owner closure",
                    ));
                }
                let val = snap
                    .get_json(SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE, &mat_key)
                    .map_err(SubjectSoulStoreFailure::from_store)?
                    .ok_or_else(|| {
                        SubjectSoulStoreFailure::repair("current Soul revision material is missing")
                    })?;
                let mat: SubjectSoulRevisionMaterialV1 = decode_value(&val)
                    .map_err(|e| SubjectSoulStoreFailure::repair(e.to_string()))?;
                mat.validate_contract()
                    .map_err(SubjectSoulStoreFailure::contract)?;
                if mat.content_digest != expected_digest {
                    return Err(SubjectSoulStoreFailure::repair(
                        "current Soul revision material digest differs from head",
                    ));
                }
                closure_map.insert(
                    (
                        SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE.to_string(),
                        mat_key,
                    ),
                    val,
                );
                Some(mat)
            }
            None => None,
        },
        SubjectSoulReadSelectorV1::Exact {
            generation,
            revision,
            material_digest,
        } => {
            let target_key = subject_soul_revision_material_key(
                memory_space_id,
                &request.target_subject_id,
                soul_id,
                *generation,
                *revision,
            )
            .map_err(SubjectSoulStoreFailure::from_store)?;
            let in_live_scope = (*generation == head.generation
                && manifest.entries.iter().any(|e| {
                    e.namespace == SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE
                        && e.physical_key == target_key
                        && e.content_digest == *material_digest
                }))
                || head.retained_revision_refs.contains(&target_key);
            if !in_live_scope {
                return read_terminated_generation(
                    snap,
                    &head,
                    &manifest,
                    gen,
                    &mut closure_map,
                    *generation,
                    *revision,
                    material_digest,
                );
            }
            let val = snap
                .get_json(SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE, &target_key)
                .map_err(SubjectSoulStoreFailure::from_store)?
                .ok_or_else(|| {
                    SubjectSoulStoreFailure::repair("selected Soul material is missing")
                })?;
            let mat: SubjectSoulRevisionMaterialV1 =
                decode_value(&val).map_err(|e| SubjectSoulStoreFailure::repair(e.to_string()))?;
            mat.validate_contract()
                .map_err(SubjectSoulStoreFailure::contract)?;
            if mat.content_digest != *material_digest {
                return Err(SubjectSoulStoreFailure::expected_state(
                    SubjectSoulLifecycleErrorKey::GenerationConflict,
                    "exact Soul selector material digest mismatch",
                ));
            }
            closure_map.insert(
                (
                    SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE.to_string(),
                    target_key,
                ),
                val,
            );
            Some(mat)
        }
    };

    let mut manifest_live_sources = Vec::new();
    let mut retained_live_sources = Vec::new();
    let mut retained_live_materials = Vec::new();
    let mut required_rel_ids = BTreeSet::new();
    let mut persona_turn_keys = Vec::new();

    for entry in &manifest.entries {
        let val = snap
            .get_json(&entry.namespace, &entry.physical_key)
            .map_err(SubjectSoulStoreFailure::from_store)?
            .ok_or_else(|| {
                SubjectSoulStoreFailure::repair(format!(
                    "manifest entry ({}, {}) is missing",
                    entry.namespace, entry.physical_key
                ))
            })?;
        verify_manifest_entry(
            entry,
            &val,
            &head,
            &manifest,
            &mut required_rel_ids,
            &mut persona_turn_keys,
        )?;
        for src in &entry.source_lineage {
            let withdrawn_history = manifest.source_review.withdrawn_sources.contains(src)
                && matches!(
                    entry.namespace.as_str(),
                    SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE
                        | "self_authored_core"
                        | "core_revision_ledger"
                );
            if !withdrawn_history {
                manifest_live_sources.push(src.clone());
            }
        }
        closure_map.insert((entry.namespace.clone(), entry.physical_key.clone()), val);
    }

    for rev_key in &head.retained_revision_refs {
        let entry_key = (
            SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE.to_string(),
            rev_key.clone(),
        );
        let val = if let Some(existing) = closure_map.get(&entry_key) {
            existing.clone()
        } else {
            let fetched = snap
                .get_json(SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE, rev_key)
                .map_err(SubjectSoulStoreFailure::from_store)?
                .ok_or_else(|| {
                    SubjectSoulStoreFailure::repair("retained Soul revision is missing")
                })?;
            closure_map.insert(entry_key, fetched.clone());
            fetched
        };
        let mat: SubjectSoulRevisionMaterialV1 =
            decode_value(&val).map_err(|e| SubjectSoulStoreFailure::repair(e.to_string()))?;
        mat.validate_contract()
            .map_err(SubjectSoulStoreFailure::contract)?;
        let expected_rev_key = subject_soul_revision_material_key(
            &mat.memory_space_id,
            &mat.subject_id,
            &mat.soul_id,
            mat.generation,
            mat.revision,
        )
        .map_err(SubjectSoulStoreFailure::from_store)?;
        if expected_rev_key != *rev_key
            || mat.memory_space_id != head.memory_space_id
            || mat.subject_id != head.subject_id
            || mat.soul_id != head.soul_id
        {
            return Err(SubjectSoulStoreFailure::repair(
                "retained Soul revision owner or canonical key mismatch",
            ));
        }
        if !manifest.source_review.denies_revision(&mat) {
            for src in &mat.source_lineage {
                retained_live_sources.push(src.clone());
            }
            retained_live_materials.push(mat);
        }
    }

    for tomb_key in &head.retained_tombstone_refs {
        let key = (
            SUBJECT_SOUL_GENERATION_TOMBSTONE_NAMESPACE.to_string(),
            tomb_key.clone(),
        );
        let val = if let Some(existing) = closure_map.get(&key) {
            existing.clone()
        } else {
            let fetched = snap
                .get_json(SUBJECT_SOUL_GENERATION_TOMBSTONE_NAMESPACE, tomb_key)
                .map_err(SubjectSoulStoreFailure::from_store)?
                .ok_or_else(|| {
                    SubjectSoulStoreFailure::repair("retained Soul tombstone is missing")
                })?;
            closure_map.insert(key, fetched.clone());
            fetched
        };
        let tomb: SubjectSoulGenerationTombstoneV1 = decode_value(&val)
            .map_err(|e| SubjectSoulStoreFailure::repair(format!("invalid tombstone: {e}")))?;
        tomb.validate_contract()
            .map_err(SubjectSoulStoreFailure::contract)?;
        let expected_tomb_key = subject_soul_generation_tombstone_key(
            &tomb.memory_space_id,
            &tomb.subject_id,
            &tomb.soul_id,
            tomb.generation,
        )
        .map_err(SubjectSoulStoreFailure::from_store)?;
        if expected_tomb_key != *tomb_key
            || tomb.memory_space_id != head.memory_space_id
            || tomb.subject_id != head.subject_id
            || tomb.soul_id != head.soul_id
        {
            return Err(SubjectSoulStoreFailure::repair(
                "retained Soul tombstone owner or canonical key mismatch",
            ));
        }
    }

    // Hydrate and fail-closed verify every live source referenced by manifest entries
    // (Transcript + signed admission, Perception semantic digest, Evidence) & retained revisions.
    for (src, require_admission) in manifest_live_sources
        .iter()
        .map(|s| (s, true))
        .chain(retained_live_sources.iter().map(|s| (s, false)))
    {
        let (ns, key) =
            subject_soul_source_address(src).map_err(SubjectSoulStoreFailure::from_store)?;
        let val = if let Some(existing) = closure_map.get(&(ns.clone(), key.clone())) {
            existing.clone()
        } else {
            let fetched = snap
                .get_json(&ns, &key)
                .map_err(SubjectSoulStoreFailure::from_store)?
                .ok_or_else(|| {
                    SubjectSoulStoreFailure::repair(format!(
                        "live Soul source ({ns}/{key}) is missing"
                    ))
                })?;
            closure_map.insert((ns, key), fetched.clone());
            fetched
        };
        verify_live_source(&val, &manifest, src, require_admission)?;
    }

    // Verify Transcript-Perception causal binding for all live manifest entries & retained revisions.
    for entry in &manifest.entries {
        if !entry
            .source_lineage
            .iter()
            .any(|s| manifest.source_review.withdrawn_sources.contains(s))
        {
            validate_perception_soul_transcript_binding(&closure_map, &entry.source_lineage)?;
        }
    }
    for mat in &retained_live_materials {
        validate_perception_soul_transcript_binding(&closure_map, &mat.source_lineage)?;
    }

    // Hydrate settled transcript items for live `soul_turn_persona_evidence` (fail closed!).
    for turn_key in persona_turn_keys {
        let raw_header = closure_map
            .get(&(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(), turn_key))
            .cloned()
            .ok_or_else(|| {
                SubjectSoulStoreFailure::repair("persona evidence transcript header is missing")
            })?;
        let header: TranscriptTurnHeader = decode_value(&raw_header).map_err(|e| {
            SubjectSoulStoreFailure::repair(format!("invalid persona transcript header: {e}"))
        })?;
        if header.item_count > 0 && header.first_item_seq <= header.last_item_seq {
            for seq in header.first_item_seq..=header.last_item_seq {
                let ik = TranscriptItemRecord::storage_key_for(
                    &header.key,
                    &header.mounted_subject_id,
                    seq,
                );
                if let Some(iv) = snap
                    .get_json(CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE, &ik)
                    .map_err(SubjectSoulStoreFailure::from_store)?
                {
                    closure_map
                        .insert((CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE.to_string(), ik), iv);
                }
            }
        }
    }
    for entry in &manifest.entries {
        if entry.namespace == TURN_PERSONA_EVIDENCE_NAMESPACE {
            let val = closure_map
                .get(&(entry.namespace.clone(), entry.physical_key.clone()))
                .ok_or_else(|| SubjectSoulStoreFailure::repair("persona evidence missing"))?;
            verify_turn_persona_evidence(&closure_map, val)?;
        }
    }

    // Required relationships referenced by projections MUST exist; caller-requested one is optional.
    for rid in &required_rel_ids {
        hydrate_relationship(
            snap,
            memory_space_id,
            &request.target_subject_id,
            rid,
            true,
            &mut closure_map,
            &mut rel_sources,
            &mut rel_manifests,
        )?;
    }
    if let Some(rid) = relationship_id {
        if !required_rel_ids.contains(rid) {
            hydrate_relationship(
                snap,
                memory_space_id,
                &request.target_subject_id,
                rid,
                false,
                &mut closure_map,
                &mut rel_sources,
                &mut rel_manifests,
            )?;
        }
    }

    let current_material = match head.current_revision {
        Some(rev) => {
            let key = subject_soul_revision_material_key(
                memory_space_id,
                &request.target_subject_id,
                soul_id,
                head.generation,
                rev,
            )
            .map_err(SubjectSoulStoreFailure::from_store)?;
            let val = closure_map
                .get(&(SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE.to_string(), key))
                .ok_or_else(|| {
                    SubjectSoulStoreFailure::repair("current Soul revision material is missing")
                })?;
            Some(
                decode_value::<SubjectSoulRevisionMaterialV1>(val).map_err(|e| {
                    SubjectSoulStoreFailure::repair(format!("invalid current Soul material: {e}"))
                })?,
            )
        }
        None => None,
    };

    // Validate every persisted relationship projection against its hydrated source + current material.
    for entry in &manifest.entries {
        if entry.namespace != SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE {
            continue;
        }
        let val = closure_map
            .get(&(entry.namespace.clone(), entry.physical_key.clone()))
            .ok_or_else(|| SubjectSoulStoreFailure::repair("relationship projection missing"))?;
        let proj: SubjectSoulRelationshipProjectionV1 =
            decode_value(val).map_err(|e| SubjectSoulStoreFailure::repair(e.to_string()))?;
        let source = rel_sources.get(&proj.relationship_id).ok_or_else(|| {
            SubjectSoulStoreFailure::repair("projected relationship source is missing")
        })?;
        let material = current_material.as_ref().ok_or_else(|| {
            SubjectSoulStoreFailure::repair(
                "relationship projection requires current Soul material",
            )
        })?;
        proj.validate_contract(source, material)
            .map_err(SubjectSoulStoreFailure::contract)?;
    }

    let mut current_core = None;
    let mut current_core_document = None;
    let mut current_ledger = None;
    let mut current_ledger_document = None;
    for entry in &manifest.entries {
        if entry.revision != head.current_revision {
            continue;
        }
        let Some(val) = closure_map.get(&(entry.namespace.clone(), entry.physical_key.clone()))
        else {
            continue;
        };
        if entry.namespace == "self_authored_core" {
            let doc: SubjectSoulOwnedDocumentV1 =
                decode_value(val).map_err(|e| SubjectSoulStoreFailure::repair(e.to_string()))?;
            let core: SelfAuthoredCore = decode_value(&doc.body).map_err(|e| {
                SubjectSoulStoreFailure::repair(format!("invalid current Core: {e}"))
            })?;
            current_core = Some(core);
            current_core_document = Some(doc);
        } else if entry.namespace == "core_revision_ledger" {
            let doc: SubjectSoulOwnedDocumentV1 =
                decode_value(val).map_err(|e| SubjectSoulStoreFailure::repair(e.to_string()))?;
            let ledger: CoreRevisionLedger = decode_value(&doc.body).map_err(|e| {
                SubjectSoulStoreFailure::repair(format!("invalid current Core ledger: {e}"))
            })?;
            current_ledger = Some(ledger);
            current_ledger_document = Some(doc);
        }
    }

    SubjectSoulVerifiedSnapshotV1 {
        head: head.clone(),
        manifest: manifest.clone(),
        current_material: current_material.clone(),
        current_core: current_core.clone(),
        current_core_document: current_core_document.clone(),
        current_revision_ledger: current_ledger.clone(),
        current_revision_ledger_document: current_ledger_document.clone(),
    }
    .validate_contract()
    .map_err(SubjectSoulStoreFailure::contract)?;

    let historical_exact = matches!(request.selector, SubjectSoulReadSelectorV1::Exact { .. });
    let view_state = if historical_exact && selected_material.is_some() {
        SubjectSoulLifecycleStateV1::Active
    } else {
        head.state
    };
    let source_read_availability = if selected_material
        .as_ref()
        .is_some_and(|m| manifest.source_review.denies_revision(m))
    {
        SubjectSoulSourceReadAvailabilityV1::RevisionSourceWithdrawn
    } else if let Some(basis) = manifest.source_review.pending_basis() {
        SubjectSoulSourceReadAvailabilityV1::SourceReviewPending { basis }
    } else {
        SubjectSoulSourceReadAvailabilityV1::Available
    };
    let runtime_private_core = (matches!(request.view, SubjectSoulReadViewV1::RuntimePrivate)
        && !manifest.source_review.requires_review()
        && selected_material
            .as_ref()
            .is_none_or(|m| !manifest.source_review.denies_revision(m)))
    .then(|| selected_material.as_ref().map(|m| m.core.clone()))
    .flatten();

    let view = VerifiedSubjectSoulReadViewV1 {
        memory_space_id: head.memory_space_id.clone(),
        subject_id: head.subject_id.clone(),
        soul_id: head.soul_id.clone(),
        state: view_state,
        generation: selected_material
            .as_ref()
            .map_or(head.generation, |m| m.generation),
        revision: selected_material.as_ref().map(|m| m.revision),
        material_digest: selected_material.as_ref().map(|m| m.content_digest.clone()),
        origin: selected_material.as_ref().map(|m| m.provenance.origin),
        requested_view: request.view,
        source_read_availability,
        runtime_private_core,
        governed_disclosure: None,
        head_digest: head.head_digest.clone(),
        manifest_digest: manifest.closure_digest.clone(),
    };
    view.validate_contract()
        .map_err(SubjectSoulStoreFailure::contract)?;
    let digest = compute_snapshot_state_digest(gen, &closure_map);

    Ok(SubjectSoulVerifiedStoreRead {
        outcome: SubjectSoulReadOutcomeV1::Verified {
            view: Box::new(view),
        },
        head: Some(head),
        manifest: Some(manifest),
        selected_material,
        current_material,
        current_core,
        current_core_document,
        current_ledger,
        current_ledger_document,
        closure_documents: closure_map.into_iter().collect(),
        relationship_sources: rel_sources,
        relationship_source_manifests: rel_manifests,
        snapshot_state_digest: digest,
    })
}

#[allow(clippy::too_many_arguments)]
fn read_terminated_generation(
    snap: &dyn StorageSnapshot,
    head: &SubjectSoulLifecycleHeadV1,
    manifest: &SubjectSoulScopeManifestV1,
    gen: u64,
    closure_map: &mut BTreeMap<(String, String), Value>,
    target_generation: u64,
    target_revision: u64,
    target_digest: &str,
) -> std::result::Result<SubjectSoulVerifiedStoreRead, SubjectSoulStoreFailure> {
    let mut matched = None;
    let mut observed_generation = false;
    for tomb_key in &head.retained_tombstone_refs {
        let val = snap
            .get_json(SUBJECT_SOUL_GENERATION_TOMBSTONE_NAMESPACE, tomb_key)
            .map_err(SubjectSoulStoreFailure::from_store)?
            .ok_or_else(|| SubjectSoulStoreFailure::repair("retained Soul tombstone is missing"))?;
        let tomb: SubjectSoulGenerationTombstoneV1 = decode_value(&val)
            .map_err(|e| SubjectSoulStoreFailure::repair(format!("invalid tombstone: {e}")))?;
        tomb.validate_contract()
            .map_err(SubjectSoulStoreFailure::contract)?;
        let canonical = subject_soul_generation_tombstone_key(
            &tomb.memory_space_id,
            &tomb.subject_id,
            &tomb.soul_id,
            tomb.generation,
        )
        .map_err(SubjectSoulStoreFailure::from_store)?;
        if canonical != *tomb_key
            || tomb.memory_space_id != head.memory_space_id
            || tomb.subject_id != head.subject_id
            || tomb.soul_id != head.soul_id
        {
            return Err(SubjectSoulStoreFailure::repair(
                "retained Soul tombstone owner/address mismatch",
            ));
        }
        if tomb.generation == target_generation {
            observed_generation = true;
            if tomb.terminal_revision == Some(target_revision)
                && tomb.terminal_material_digest.as_deref() == Some(target_digest)
            {
                matched = Some(tomb);
            }
        }
        closure_map.insert(
            (
                SUBJECT_SOUL_GENERATION_TOMBSTONE_NAMESPACE.to_string(),
                tomb_key.clone(),
            ),
            val,
        );
    }
    let Some(tomb) = matched else {
        return Err(SubjectSoulStoreFailure::expected_state(
            SubjectSoulLifecycleErrorKey::GenerationConflict,
            if observed_generation {
                "terminated Soul selector revision/digest conflicts with tombstone"
            } else {
                "exact Soul selector is outside current and terminated generation metadata"
            },
        ));
    };
    let terminal = SubjectSoulTerminatedGenerationV1 {
        generation: tomb.generation,
        terminal_revision: tomb.terminal_revision,
        terminal_material_digest: tomb.terminal_material_digest,
        terminal_action: tomb.terminal_action,
        tombstone_digest: tomb.tombstone_digest,
        terminated_at: tomb.terminated_at,
        current_generation: head.generation,
        current_state: head.state,
    };
    terminal
        .validate_contract()
        .map_err(SubjectSoulStoreFailure::contract)?;
    let outcome = SubjectSoulReadOutcomeV1::TerminatedGeneration {
        memory_space_id: head.memory_space_id.clone(),
        subject_id: head.subject_id.clone(),
        soul_id: head.soul_id.clone(),
        terminal: Box::new(terminal),
    };
    outcome
        .validate_contract()
        .map_err(SubjectSoulStoreFailure::contract)?;
    let digest = compute_snapshot_state_digest(gen, closure_map);
    Ok(SubjectSoulVerifiedStoreRead {
        outcome,
        head: Some(head.clone()),
        manifest: Some(manifest.clone()),
        selected_material: None,
        current_material: None,
        current_core: None,
        current_core_document: None,
        current_ledger: None,
        current_ledger_document: None,
        closure_documents: closure_map.clone().into_iter().collect(),
        relationship_sources: BTreeMap::new(),
        relationship_source_manifests: BTreeMap::new(),
        snapshot_state_digest: digest,
    })
}
