//! Reduce authoritative bodies to their proven facet revisions and privacy before validating the index.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) enum FacetPostImageMode {
    FullSnapshot,
    TransactionDelta,
}

pub(in super::super) fn validate_facet_post_image_in_tx(
    batch: &StoreMutationBatch,
    before: &BackendTransactionState,
    after: &BackendTransactionState,
    tx_image: Option<&crate::store_internal::transaction::DecodedTxImage<'_>>,
) -> Result<()> {
    let mode = if batch_withdraws_transcript_sources(batch) {
        FacetPostImageMode::FullSnapshot
    } else {
        FacetPostImageMode::TransactionDelta
    };
    facet_post_image_in_tx(batch, before, after, None, &BTreeSet::new(), mode, tx_image)
}

pub(in super::super) fn facet_post_image(
    batch: &StoreMutationBatch,
    before: &BackendTransactionState,
    after: &BackendTransactionState,
    source: Option<&dyn FactualSnapshotAuthority>,
    external_owners: &BTreeSet<GovernedMemoryOwnerRef>,
    mode: FacetPostImageMode,
) -> Result<()> {
    facet_post_image_in_tx(batch, before, after, source, external_owners, mode, None)
}

fn facet_post_image_in_tx(
    batch: &StoreMutationBatch,
    before: &BackendTransactionState,
    after: &BackendTransactionState,
    source: Option<&dyn FactualSnapshotAuthority>,
    external_owners: &BTreeSet<GovernedMemoryOwnerRef>,
    mode: FacetPostImageMode,
    tx_image: Option<&crate::store_internal::transaction::DecodedTxImage<'_>>,
) -> Result<()> {
    let source_withdrawal = batch_withdraws_transcript_sources(batch);
    let facet_touched = !external_owners.is_empty()
        || source_withdrawal
        || batch_mutates_namespace(
            batch,
            crate::store_internal::schema::LONG_TERM_VERSION_MATERIAL_NAMESPACE,
        )
        || batch_mutates_namespace(
            batch,
            crate::store_internal::schema::LONG_TERM_HEAD_MANIFEST_NAMESPACE,
        )
        || batch_mutates_namespace(batch, GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE)
        || batch_mutates_namespace(batch, MEMORY_FACET_INDEX_NAMESPACE)
        || batch_mutates_namespace(batch, MEMORY_FACET_POSTING_NAMESPACE);
    if !facet_touched {
        return Ok(());
    }
    let memory_space_id = batch.scope.memory_space_id.as_str();
    let facet_owner_keys = batch_json_keys(batch, MEMORY_FACET_INDEX_NAMESPACE);
    let facet_posting_keys = batch_json_keys(batch, MEMORY_FACET_POSTING_NAMESPACE);
    let long_term_facet_transaction = external_owners
        .iter()
        .any(|owner| owner.owner_plane == GovernedMemoryOwnerPlane::LongTerm)
        || source_withdrawal
        || batch_mutates_namespace(
            batch,
            crate::store_internal::schema::LONG_TERM_VERSION_MATERIAL_NAMESPACE,
        )
        || batch_mutates_namespace(
            batch,
            crate::store_internal::schema::LONG_TERM_HEAD_MANIFEST_NAMESPACE,
        )
        || facet_owner_keys.iter().any(|key| {
            [after, before].into_iter().any(|state| {
                state
                    .json
                    .get(&(MEMORY_FACET_INDEX_NAMESPACE.to_string(), key.clone()))
                    .and_then(|value| {
                        bm_core::compact_runtime::json::from_value_ref::<MemoryFacetIndexDoc>(
                            &value,
                        )
                        .ok()
                    })
                    .is_some_and(|doc| {
                        doc.owner_ref.owner_plane == GovernedMemoryOwnerPlane::LongTerm
                    })
            })
        })
        || facet_posting_keys.iter().any(|key| {
            [after, before].into_iter().any(|state| {
                let value = state
                    .json
                    .get(&(MEMORY_FACET_POSTING_NAMESPACE.to_string(), key.clone()));
                value.is_some_and(|value| {
                    bm_core::compact_runtime::json::from_value_ref::<MemoryFacetIndexManifest>(
                        &value,
                    )
                    .is_ok_and(|manifest| manifest.subject_id == memory_space_id)
                        || bm_core::compact_runtime::json::from_value_ref::<MemoryFacetPostingDoc>(
                            &value,
                        )
                        .is_ok_and(|posting| posting.subject_id == memory_space_id)
                })
            })
        });
    let subject_id = if long_term_facet_transaction {
        memory_space_id
    } else {
        batch.scope.subject_id.as_str()
    };
    let manifest_key = memory_facet_manifest_key(memory_space_id, subject_id).map_err(|error| {
        Error::config(
            "memory_write_transaction_owner_facet_post_image_invalid",
            format!("facet manifest key: {error:?}"),
        )
    })?;
    let manifest = governed_image::<MemoryFacetIndexManifest>(
        MEMORY_FACET_POSTING_NAMESPACE,
        &manifest_key,
        before,
        after,
    )?;

    let mut owner_refs = BTreeSet::new();
    let mut posting_keys = BTreeSet::new();
    if mode == FacetPostImageMode::FullSnapshot {
        for value in [manifest.before.as_ref(), manifest.after.as_ref()]
            .into_iter()
            .flatten()
        {
            owner_refs.extend(
                value
                    .owner_versions
                    .iter()
                    .map(|owner| owner.owner_ref.clone()),
            );
            posting_keys.extend(
                value
                    .posting_revisions
                    .iter()
                    .map(|posting| posting.posting_key.clone()),
            );
        }
    }

    let mut facet_keys = batch_json_keys(batch, MEMORY_FACET_INDEX_NAMESPACE);
    for owner_ref in owner_refs.clone() {
        facet_keys.insert(
            scoped_memory_facet_owner_storage_key(memory_space_id, subject_id, &owner_ref)
                .map_err(|error| {
                    Error::config(
                        "memory_write_transaction_owner_facet_post_image_invalid",
                        format!("facet owner key: {error:?}"),
                    )
                })?,
        );
    }
    for mutation in &batch.mutations {
        match mutation {
            StoreMutation::PutJson {
                namespace, value, ..
            } if namespace
                == crate::store_internal::schema::LONG_TERM_VERSION_MATERIAL_NAMESPACE =>
            {
                let material = bm_core::compact_runtime::json::from_value_ref::<
                    LongTermMemoryVersionMaterial,
                >(&value)
                .map_err(|error| {
                    Error::config(
                        "memory_write_transaction_post_image_decode_failed",
                        error.to_string(),
                    )
                })?;
                owner_refs.insert(material.owner_ref);
            }
            StoreMutation::PutJson {
                namespace, value, ..
            } if namespace == crate::store_internal::schema::LONG_TERM_HEAD_MANIFEST_NAMESPACE => {
                let head = bm_core::compact_runtime::json::from_value_ref::<
                    LongTermMemoryHeadManifest,
                >(&value)
                .map_err(|error| {
                    Error::config(
                        "memory_write_transaction_post_image_decode_failed",
                        error.to_string(),
                    )
                })?;
                owner_refs.insert(head.owner_ref);
            }
            StoreMutation::DeleteJson { namespace, key, .. }
                if namespace
                    == crate::store_internal::schema::LONG_TERM_HEAD_MANIFEST_NAMESPACE =>
            {
                if let Some(value) = before.json.get(&(namespace.clone(), key.clone())) {
                    if let Ok(head) = bm_core::compact_runtime::json::from_value_ref::<
                        LongTermMemoryHeadManifest,
                    >(&value)
                    {
                        owner_refs.insert(head.owner_ref);
                    }
                }
            }
            StoreMutation::PutJson {
                namespace, value, ..
            } if namespace == GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE => {
                let owner = bm_core::compact_runtime::json::from_value_ref::<
                    GovernedEvidenceDocument,
                >(&value)
                .map_err(|error| {
                    Error::config(
                        "memory_write_transaction_post_image_decode_failed",
                        error.to_string(),
                    )
                })?;
                owner_refs.insert(GovernedMemoryOwnerRef::new(
                    GovernedMemoryOwnerPlane::EvidenceDocument,
                    owner.document_id,
                ));
            }
            StoreMutation::DeleteJson { namespace, key, .. }
                if namespace == GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE =>
            {
                if let Some(value) = before.json.get(&(namespace.clone(), key.clone())) {
                    if let Ok(owner) = bm_core::compact_runtime::json::from_value_ref::<
                        GovernedEvidenceDocument,
                    >(&value)
                    {
                        owner_refs.insert(GovernedMemoryOwnerRef::new(
                            GovernedMemoryOwnerPlane::EvidenceDocument,
                            owner.document_id,
                        ));
                    }
                }
            }
            _ => {}
        }
    }
    owner_refs.extend(external_owners.iter().cloned());
    for owner_ref in &owner_refs {
        facet_keys.insert(
            scoped_memory_facet_owner_storage_key(memory_space_id, subject_id, owner_ref).map_err(
                |error| {
                    Error::config(
                        "memory_write_transaction_owner_facet_post_image_invalid",
                        format!("facet owner key: {error:?}"),
                    )
                },
            )?,
        );
    }
    let mut facet_owners = Vec::new();
    for key in facet_keys {
        let image = governed_image::<MemoryFacetIndexDoc>(
            MEMORY_FACET_INDEX_NAMESPACE,
            &key,
            before,
            after,
        )?;
        if image.before.is_none() && image.after.is_none() && !facet_owner_keys.contains(&key) {
            continue;
        }
        if let Some(doc) = image.after.as_ref().or(image.before.as_ref()) {
            owner_refs.insert(doc.owner_ref.clone());
        }
        facet_owners.push(image);
    }

    posting_keys.extend(batch_json_keys(batch, MEMORY_FACET_POSTING_NAMESPACE));
    posting_keys.remove(&manifest_key);
    let postings = posting_keys
        .into_iter()
        .map(|key| {
            governed_image::<MemoryFacetPostingDoc>(
                MEMORY_FACET_POSTING_NAMESPACE,
                &key,
                before,
                after,
            )
        })
        .collect::<Result<Vec<_>>>()?;
    let mut observed = MemoryFacetOwnerObservations::default();
    let evidence_manifest = if source.is_none() {
        let key = governed_evidence_source_claim_manifest_key(memory_space_id, subject_id)?;
        governed_image::<GovernedEvidenceSourceClaimManifest>(
            GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE,
            &key,
            before,
            after,
        )?
    } else {
        GovernedDocumentImage {
            physical_key: String::new(),
            before: None,
            after: None,
        }
    };
    let mut facet_owner_after_by_ref: BTreeMap<&GovernedMemoryOwnerRef, &MemoryFacetIndexDoc> =
        BTreeMap::new();
    for facet in facet_owners.iter().filter_map(|im| im.after.as_ref()) {
        facet_owner_after_by_ref
            .entry(&facet.owner_ref)
            .or_insert(facet);
    }
    let owner_tx = if source.is_some() { None } else { tx_image };
    for owner_ref in owner_refs {
        let physical = source
            .map(|reader| reader.owner_state(memory_space_id, &owner_ref))
            .transpose()?;
        let before = physical.as_ref().unwrap_or(before);
        let after = physical.as_ref().unwrap_or(after);
        match owner_ref.owner_plane {
            GovernedMemoryOwnerPlane::LongTerm => {
                let image = governed_long_term_material_image_in_tx(
                    memory_space_id,
                    memory_space_id,
                    &owner_ref,
                    before,
                    after,
                    owner_tx,
                )?;
                let projection = image
                    .after
                    .as_ref()
                    .map(|material| project_long_term_evidence_from_image(after, material))
                    .transpose()?;
                observed.observe_long_term(
                    &image,
                    memory_space_id,
                    memory_space_id,
                    projection
                        .as_ref()
                        .is_some_and(|entry| !entry.content.is_empty()),
                );
                if let Some(projected) = projection {
                    if let Some(&facet) = facet_owner_after_by_ref.get(&owner_ref) {
                        let expected = build_long_term_memory_facet_index_doc(
                            &projected,
                            memory_space_id.to_string(),
                            facet.subject_ids.clone(),
                            facet.facet_index_revision,
                        )
                        .map_err(|error| {
                            Error::config("long_term_source_facet", error.to_string())
                        })?;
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
                let image = governed_image_in_tx::<GovernedEvidenceDocument>(
                    GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE,
                    &key,
                    before,
                    after,
                    owner_tx,
                )?;
                if source.is_some() || image.before.is_some() || image.after.is_some() {
                    observed.observe_evidence(&image, memory_space_id, subject_id);
                } else if let (Some(before_manifest), Some(after_manifest)) = (
                    evidence_manifest.before.as_ref(),
                    evidence_manifest.after.as_ref(),
                ) {
                    if before_manifest.memory_space_id == memory_space_id
                        && before_manifest.mounted_subject_id == subject_id
                        && after_manifest.memory_space_id == memory_space_id
                        && after_manifest.mounted_subject_id == subject_id
                    {
                        if let (Some(before_binding), Some(after_binding)) = (
                            before_manifest.binding_for_owner(&key),
                            after_manifest.binding_for_owner(&key),
                        ) {
                            if before_binding == after_binding
                                && before_binding.document_id == owner_ref.owner_id
                                && before_binding.validate().is_ok()
                            {
                                observed.observe_untouched_evidence_binding(
                                    &before_binding.document_id,
                                    before_binding.owner_revision,
                                    before_binding.privacy,
                                );
                                continue;
                            }
                        }
                    }
                    observed.observe_evidence(&image, memory_space_id, subject_id);
                } else {
                    observed.observe_evidence(&image, memory_space_id, subject_id);
                }
            }
            _ => {
                return Err(Error::config(
                    "memory_write_transaction_owner_facet_post_image_invalid",
                    format!(
                        "unsupported governed facet owner plane {}",
                        owner_ref.owner_plane.as_str()
                    ),
                ))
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
            bm_core::memory::validate_memory_facet_delta_post_image(&closure, observed)
        }
    };
    ensure_post_image_validation(
        "memory_write_transaction_owner_facet_post_image_invalid",
        validation,
    )
}
