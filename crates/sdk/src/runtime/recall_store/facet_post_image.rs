//! Governed owner Memory Facet post-image closure validation (Delta & FullSnapshot modes).
//!
//! Single semantic owner for `validate_governed_owner_facet_closure_in_batch`, covering
//! LongTerm and EvidenceDocument owners, deletes, material-only writes, and transcript/visual
//! source withdrawals.

use std::collections::{BTreeMap, BTreeSet};

use bm_core::memory::{
    build_long_term_memory_facet_index_doc, long_term_version_head_key,
    long_term_version_material_key, memory_facet_manifest_key,
    scoped_governed_evidence_document_key, scoped_memory_facet_owner_storage_key,
    validate_memory_facet_delta_post_image, validate_memory_facet_post_image_with_owners,
    ConversationKey, GovernedDocumentImage, GovernedEvidenceDocument, GovernedMemoryOwnerPlane,
    GovernedMemoryOwnerRef, LongTermMemoryEntry, LongTermMemoryHeadManifest,
    LongTermMemoryVersionMaterial, LongTermMemoryVersionMaterialImage, MemoryFacetIndexDoc,
    MemoryFacetIndexManifest, MemoryFacetOwnerObservations, MemoryFacetPostImageClosure,
    MemoryFacetPostingDoc, TranscriptEvidenceRef, TranscriptTurnHeader,
    MEMORY_FACET_INDEX_NAMESPACE, MEMORY_FACET_POSTING_NAMESPACE,
};
use bm_core::{Error, Result};
use serde_json::Value;

use crate::runtime::soul_store::read_verify::decode_episode_source_identity;
use crate::storage::backend::StorageSnapshot;
use crate::storage::schema::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE;
use crate::storage::types::{Mutation, WriteBatch};

use super::graph_facet::{
    batch_keys_in_ns, build_batch_overlay, load_after, load_after_raw, load_before,
    withdraws_source,
};
use super::manifests::GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE;
use super::view::perception_episode_key;
use super::{
    LONG_TERM_HEAD_MANIFEST_NAMESPACE, LONG_TERM_VERSION_MATERIAL_NAMESPACE,
    PERCEPTION_EPISODE_NAMESPACE, PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE,
};

const FACET_POST_IMAGE_STAGE: &str = "memory_write_transaction_owner_facet_post_image_invalid";
const SOURCE_CLOSURE_STAGE: &str = "long_term_source_closure";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FacetPostImageMode {
    FullSnapshot,
    TransactionDelta,
}

fn batch_withdraws_sources(batch: &WriteBatch) -> bool {
    batch.mutations.iter().any(|m| match m {
        Mutation::PutJson {
            namespace, value, ..
        } if namespace == CONVERSATION_TRANSCRIPT_TURN_NAMESPACE => withdraws_source(value),
        Mutation::PutJson { namespace, .. }
            if namespace == PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE =>
        {
            true
        }
        _ => false,
    })
}

fn factual_source_from_overlay(
    snap: &dyn StorageSnapshot,
    overlay: &BTreeMap<(String, String), Option<Value>>,
    source: &TranscriptEvidenceRef,
) -> Result<TranscriptTurnHeader> {
    let subject = source
        .subject_id
        .as_deref()
        .ok_or_else(|| Error::config(SOURCE_CLOSURE_STAGE, "source lacks exact subject"))?;
    let key = ConversationKey::new(
        &source.memory_space_id,
        &source.channel_id,
        &source.conversation_id,
    )?;
    let storage_key = TranscriptTurnHeader::storage_key_for(&key, subject, &source.turn_id);
    let header: TranscriptTurnHeader = load_after(
        snap,
        overlay,
        CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
        &storage_key,
        SOURCE_CLOSURE_STAGE,
    )?
    .ok_or_else(|| {
        Error::config(
            SOURCE_CLOSURE_STAGE,
            "bound source is absent from transaction image",
        )
    })?;
    if !header.turn_phase.is_settled()
        || header.key != key
        || header.mounted_subject_id != subject
        || header.turn_id != source.turn_id
    {
        return Err(Error::config(
            SOURCE_CLOSURE_STAGE,
            "source identity does not match its physical address",
        ));
    }
    Ok(header)
}

pub(super) fn project_long_term_evidence_in_overlay(
    snap: &dyn StorageSnapshot,
    overlay: &BTreeMap<(String, String), Option<Value>>,
    material: &LongTermMemoryVersionMaterial,
) -> Result<LongTermMemoryEntry> {
    let mut entry = material.to_current_projection()?;
    for source in entry.perception_sources.clone() {
        let key = perception_episode_key(
            &source.memory_space_id,
            &source.subject_id,
            &source.source,
            &source.episode_id,
        )?;
        let tombstoned =
            load_after_raw(snap, overlay, PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE, &key)?.is_some();
        let valid = !tombstoned
            && load_after_raw(snap, overlay, PERCEPTION_EPISODE_NAMESPACE, &key)?.is_some_and(
                |value| {
                    decode_episode_source_identity(&value)
                        .ok()
                        .map(|(r, _, _)| r)
                        .as_ref()
                        == Some(&source)
                },
            );
        if !valid {
            entry = entry.redact_perception_derived();
            break;
        }
    }
    let mut available = BTreeSet::new();
    for source in &entry.transcript_sources {
        let turn = factual_source_from_overlay(snap, overlay, source)?;
        if !turn
            .source_scope
            .as_deref()
            .is_some_and(|scope| scope.permits_fact_audience(&entry.subject_visibility))
        {
            return Err(Error::config_code(
                SOURCE_CLOSURE_STAGE,
                "transcript_audience_expansion",
            ));
        }
        if source.is_available_for_fact_header(&turn, entry.subject_visibility.private_scope()) {
            available.insert(source.display_citation());
        }
    }
    Ok(entry.project_transcript_evidence(|source| available.contains(&source.display_citation())))
}

/// Validates governed owner facet index post-image closure for `batch` over `snap`.
pub(crate) fn validate_governed_owner_facet_closure_in_batch(
    snap: &dyn StorageSnapshot,
    memory_space_id: &str,
    mounted_subject_id: &str,
    batch: &WriteBatch,
) -> Result<()> {
    let stage = FACET_POST_IMAGE_STAGE;
    let source_withdrawal = batch_withdraws_sources(batch);
    let facet_owner_keys = batch_keys_in_ns(batch, MEMORY_FACET_INDEX_NAMESPACE);
    let facet_posting_keys = batch_keys_in_ns(batch, MEMORY_FACET_POSTING_NAMESPACE);
    let long_term_touched = !batch_keys_in_ns(batch, LONG_TERM_HEAD_MANIFEST_NAMESPACE).is_empty()
        || !batch_keys_in_ns(batch, LONG_TERM_VERSION_MATERIAL_NAMESPACE).is_empty();
    let evidence_touched =
        !batch_keys_in_ns(batch, GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE).is_empty();
    if !source_withdrawal
        && facet_owner_keys.is_empty()
        && facet_posting_keys.is_empty()
        && !long_term_touched
        && !evidence_touched
    {
        return Ok(());
    }

    let mode = if source_withdrawal {
        FacetPostImageMode::FullSnapshot
    } else {
        FacetPostImageMode::TransactionDelta
    };
    let overlay = build_batch_overlay(batch);

    let owner_plane_in_facets = |plane: GovernedMemoryOwnerPlane| {
        facet_owner_keys.iter().any(|key| {
            [
                load_after::<MemoryFacetIndexDoc>(
                    snap,
                    &overlay,
                    MEMORY_FACET_INDEX_NAMESPACE,
                    key,
                    stage,
                )
                .ok()
                .flatten(),
                load_before::<MemoryFacetIndexDoc>(snap, MEMORY_FACET_INDEX_NAMESPACE, key, stage)
                    .ok()
                    .flatten(),
            ]
            .into_iter()
            .flatten()
            .any(|doc| doc.owner_ref.owner_plane == plane)
        })
    };
    let long_term_in_owners = owner_plane_in_facets(GovernedMemoryOwnerPlane::LongTerm);
    let evidence_in_owners = owner_plane_in_facets(GovernedMemoryOwnerPlane::EvidenceDocument);
    let long_term_in_postings = facet_posting_keys.iter().any(|key| {
        [
            load_after_raw(snap, &overlay, MEMORY_FACET_POSTING_NAMESPACE, key)
                .ok()
                .flatten(),
            snap.get_json(MEMORY_FACET_POSTING_NAMESPACE, key)
                .ok()
                .flatten(),
        ]
        .into_iter()
        .flatten()
        .any(|val| {
            bm_core::compact_runtime::json::from_value_ref::<MemoryFacetIndexManifest>(&val)
                .is_ok_and(|m| m.subject_id == memory_space_id)
                || bm_core::compact_runtime::json::from_value_ref::<MemoryFacetPostingDoc>(&val)
                    .is_ok_and(|p| p.subject_id == memory_space_id)
        })
    });
    let long_term_facet_transaction =
        long_term_touched || source_withdrawal || long_term_in_owners || long_term_in_postings;
    let evidence_facet_transaction = evidence_touched || evidence_in_owners;
    if long_term_facet_transaction
        && evidence_facet_transaction
        && memory_space_id != mounted_subject_id
    {
        return Err(Error::config_code(
            stage,
            "mixed_long_term_and_evidence_facet_scopes",
        ));
    }
    let subject_id = if long_term_facet_transaction {
        memory_space_id
    } else {
        mounted_subject_id
    };

    let manifest_key = memory_facet_manifest_key(memory_space_id, subject_id)
        .map_err(|e| Error::config(stage, format!("facet manifest key: {e:?}")))?;
    let manifest = GovernedDocumentImage::<MemoryFacetIndexManifest> {
        physical_key: manifest_key.clone(),
        before: load_before(snap, MEMORY_FACET_POSTING_NAMESPACE, &manifest_key, stage)?,
        after: load_after(
            snap,
            &overlay,
            MEMORY_FACET_POSTING_NAMESPACE,
            &manifest_key,
            stage,
        )?,
    };

    let mut owner_refs = BTreeSet::new();
    let mut posting_keys = BTreeSet::new();
    if mode == FacetPostImageMode::FullSnapshot {
        for value in [manifest.before.as_ref(), manifest.after.as_ref()]
            .into_iter()
            .flatten()
        {
            owner_refs.extend(value.owner_versions.iter().map(|o| o.owner_ref.clone()));
            posting_keys.extend(
                value
                    .posting_revisions
                    .iter()
                    .map(|p| p.posting_key.clone()),
            );
        }
    }

    for m in &batch.mutations {
        match m {
            Mutation::PutJson {
                namespace, value, ..
            } if namespace == LONG_TERM_VERSION_MATERIAL_NAMESPACE => {
                let material: LongTermMemoryVersionMaterial =
                    bm_core::compact_runtime::json::from_value_ref(value)
                        .map_err(|e| Error::config(stage, e.to_string()))?;
                owner_refs.insert(material.owner_ref);
            }
            Mutation::PutJson {
                namespace, value, ..
            } if namespace == LONG_TERM_HEAD_MANIFEST_NAMESPACE => {
                let head: LongTermMemoryHeadManifest =
                    bm_core::compact_runtime::json::from_value_ref(value)
                        .map_err(|e| Error::config(stage, e.to_string()))?;
                owner_refs.insert(head.owner_ref);
            }
            Mutation::DeleteJson { namespace, key }
            | Mutation::DeleteJsonIfPresent { namespace, key }
                if namespace == LONG_TERM_HEAD_MANIFEST_NAMESPACE =>
            {
                if let Some(head) =
                    load_before::<LongTermMemoryHeadManifest>(snap, namespace, key, stage)?
                {
                    owner_refs.insert(head.owner_ref);
                }
            }
            Mutation::PutJson {
                namespace, value, ..
            } if namespace == GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE => {
                let doc: GovernedEvidenceDocument =
                    bm_core::compact_runtime::json::from_value_ref(value)
                        .map_err(|e| Error::config(stage, e.to_string()))?;
                owner_refs.insert(GovernedMemoryOwnerRef::new(
                    GovernedMemoryOwnerPlane::EvidenceDocument,
                    doc.document_id,
                ));
            }
            Mutation::DeleteJson { namespace, key }
            | Mutation::DeleteJsonIfPresent { namespace, key }
                if namespace == GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE =>
            {
                if let Some(doc) =
                    load_before::<GovernedEvidenceDocument>(snap, namespace, key, stage)?
                {
                    owner_refs.insert(GovernedMemoryOwnerRef::new(
                        GovernedMemoryOwnerPlane::EvidenceDocument,
                        doc.document_id,
                    ));
                }
            }
            _ => {}
        }
    }

    let mut facet_keys = facet_owner_keys.clone();
    for owner_ref in &owner_refs {
        facet_keys.insert(
            scoped_memory_facet_owner_storage_key(memory_space_id, subject_id, owner_ref)
                .map_err(|e| Error::config(stage, format!("facet owner key: {e:?}")))?,
        );
    }

    let mut facet_owners = Vec::new();
    for key in facet_keys {
        let image = GovernedDocumentImage::<MemoryFacetIndexDoc> {
            physical_key: key.clone(),
            before: load_before(snap, MEMORY_FACET_INDEX_NAMESPACE, &key, stage)?,
            after: load_after(snap, &overlay, MEMORY_FACET_INDEX_NAMESPACE, &key, stage)?,
        };
        if image.before.is_none() && image.after.is_none() && !facet_owner_keys.contains(&key) {
            continue;
        }
        if let Some(doc) = image.after.as_ref().or(image.before.as_ref()) {
            owner_refs.insert(doc.owner_ref.clone());
        }
        facet_owners.push(image);
    }

    posting_keys.extend(facet_posting_keys);
    posting_keys.remove(&manifest_key);
    let mut postings = Vec::with_capacity(posting_keys.len());
    for key in posting_keys {
        postings.push(GovernedDocumentImage::<MemoryFacetPostingDoc> {
            physical_key: key.clone(),
            before: load_before(snap, MEMORY_FACET_POSTING_NAMESPACE, &key, stage)?,
            after: load_after(snap, &overlay, MEMORY_FACET_POSTING_NAMESPACE, &key, stage)?,
        });
    }

    let mut facet_owner_after_by_ref: BTreeMap<&GovernedMemoryOwnerRef, &MemoryFacetIndexDoc> =
        BTreeMap::new();
    for facet in facet_owners.iter().filter_map(|im| im.after.as_ref()) {
        facet_owner_after_by_ref
            .entry(&facet.owner_ref)
            .or_insert(facet);
    }

    let mut observed = MemoryFacetOwnerObservations::default();
    for owner_ref in &owner_refs {
        match owner_ref.owner_plane {
            GovernedMemoryOwnerPlane::LongTerm => {
                let head_key =
                    long_term_version_head_key(memory_space_id, memory_space_id, owner_ref)?;
                let before_head: Option<LongTermMemoryHeadManifest> =
                    load_before(snap, LONG_TERM_HEAD_MANIFEST_NAMESPACE, &head_key, stage)?;
                let after_head: Option<LongTermMemoryHeadManifest> = load_after(
                    snap,
                    &overlay,
                    LONG_TERM_HEAD_MANIFEST_NAMESPACE,
                    &head_key,
                    stage,
                )?;
                let (before_mk, before_mat) = resolve_long_term_current_material(
                    before_head.as_ref(),
                    memory_space_id,
                    owner_ref,
                    stage,
                    |mk| load_before(snap, LONG_TERM_VERSION_MATERIAL_NAMESPACE, mk, stage),
                )?;
                let (after_mk, after_mat) = resolve_long_term_current_material(
                    after_head.as_ref(),
                    memory_space_id,
                    owner_ref,
                    stage,
                    |mk| {
                        load_after(
                            snap,
                            &overlay,
                            LONG_TERM_VERSION_MATERIAL_NAMESPACE,
                            mk,
                            stage,
                        )
                    },
                )?;
                let mat_image = LongTermMemoryVersionMaterialImage {
                    before_physical_key: before_mk,
                    before: before_mat,
                    after_physical_key: after_mk,
                    after: after_mat,
                };
                let projection = mat_image
                    .after
                    .as_ref()
                    .map(|mat| project_long_term_evidence_in_overlay(snap, &overlay, mat))
                    .transpose()?;
                let non_empty = projection.as_ref().is_some_and(|e| !e.content.is_empty());
                observed.observe_long_term(&mat_image, memory_space_id, memory_space_id, non_empty);
                if let Some(projected) = projection {
                    if let Some(&facet) = facet_owner_after_by_ref.get(owner_ref) {
                        let expected = build_long_term_memory_facet_index_doc(
                            &projected,
                            memory_space_id.to_string(),
                            facet.subject_ids.clone(),
                            facet.facet_index_revision,
                        )
                        .map_err(|e| Error::config("long_term_source_facet", e.to_string()))?;
                        if facet != &expected {
                            return Err(Error::config(
                                "long_term_source_facet",
                                "facet differs from available owner evidence",
                            ));
                        }
                    }
                }
            }
            GovernedMemoryOwnerPlane::EvidenceDocument => {
                let key =
                    scoped_governed_evidence_document_key(memory_space_id, &owner_ref.owner_id)?;
                let image = GovernedDocumentImage::<GovernedEvidenceDocument> {
                    physical_key: key.clone(),
                    before: load_before(snap, GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE, &key, stage)?,
                    after: load_after(
                        snap,
                        &overlay,
                        GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE,
                        &key,
                        stage,
                    )?,
                };
                observed.observe_evidence(&image, memory_space_id, subject_id);
            }
            _ => {
                return Err(Error::config(
                    stage,
                    format!(
                        "unsupported governed facet owner plane {}",
                        owner_ref.owner_plane.as_str()
                    ),
                ));
            }
        }
    }

    let closure = MemoryFacetPostImageClosure {
        memory_space_id: memory_space_id.to_string(),
        long_term_owner_id: memory_space_id.to_string(),
        mounted_subject_id: subject_id.to_string(),
        long_term_owners: Vec::new(),
        evidence_document_owners: Vec::new(),
        facet_owners,
        postings,
        manifest,
    };
    let validation = match mode {
        FacetPostImageMode::FullSnapshot => {
            validate_memory_facet_post_image_with_owners(&closure, observed)
        }
        FacetPostImageMode::TransactionDelta => {
            validate_memory_facet_delta_post_image(&closure, observed)
        }
    };
    if !validation.accepted {
        return Err(Error::config(
            stage,
            format!(
                "facet post-image validation failed: {:?}",
                validation.failures
            ),
        ));
    }
    Ok(())
}

fn resolve_long_term_current_material<F>(
    head: Option<&LongTermMemoryHeadManifest>,
    memory_space_id: &str,
    owner_ref: &GovernedMemoryOwnerRef,
    stage: &'static str,
    mut load_material: F,
) -> Result<(Option<String>, Option<LongTermMemoryVersionMaterial>)>
where
    F: FnMut(&str) -> Result<Option<LongTermMemoryVersionMaterial>>,
{
    let Some(h) = head else {
        return Ok((None, None));
    };
    if !h.validate_contract().accepted
        || h.memory_space_id != memory_space_id
        || h.factual_owner_id != memory_space_id
        || h.owner_ref != *owner_ref
    {
        return Err(Error::config(
            stage,
            "long-term head has invalid contract, scope, or owner binding",
        ));
    }
    if h.terminal_transition_ref.is_some() {
        return Ok((None, None));
    }
    let retained = h
        .retained_revision_digests
        .iter()
        .find(|entry| entry.owner_revision == h.current_revision)
        .ok_or_else(|| Error::config(stage, "long-term head has no current retained material"))?;
    let mk = long_term_version_material_key(
        memory_space_id,
        memory_space_id,
        owner_ref,
        h.current_revision,
    )?;
    let mat = load_material(&mk)?.ok_or_else(|| {
        Error::config(stage, format!("long-term current material {mk} is missing"))
    })?;
    if !mat.validate_contract().accepted
        || mat.memory_space_id != memory_space_id
        || mat.factual_owner_id != memory_space_id
        || mat.owner_ref != *owner_ref
        || mat.owner_revision != h.current_revision
        || mat.content_digest != retained.content_digest
    {
        return Err(Error::config(
            stage,
            format!("long-term current material {mk} differs from its exact head binding"),
        ));
    }
    Ok((Some(mk), Some(mat)))
}
