use super::*;

pub(super) fn thick_plane_json_belongs_to_scope(
    namespace: &str,
    key: &str,
    value: &serde_json::Value,
    scope: &crate::StoreScopedProjectionScope,
    mounted_subject_id: &str,
    long_term_owner_id: &str,
) -> Option<bool> {
    let matched =
        match namespace {
            super::super::perception::PERCEPTION_EPISODE_NAMESPACE => {
                bm_core::compact_runtime::json::from_value::<
                    super::super::perception::PerceptionEpisodeEvidenceV1,
                >(value.clone())
                .is_ok_and(|episode| {
                    episode.memory_space_id == scope.memory_space_id
                        && episode.subject_id == mounted_subject_id
                        && episode.key().is_ok_and(|expected| expected == key)
                })
            }
            super::super::perception::PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE => {
                bm_core::compact_runtime::json::from_value::<
                    bm_core::memory::PerceptionSourceDependentsRootV1,
                >(value.clone())
                .is_ok_and(|root| {
                    root.source.memory_space_id == scope.memory_space_id
                        && root.source.subject_id == mounted_subject_id
                        && super::super::perception::perception_episode_storage_key(
                            &root.source.memory_space_id,
                            &root.source.subject_id,
                            &root.source.source,
                            &root.source.episode_id,
                        )
                        .is_ok_and(|expected| expected == key)
                        && root.validate_contract().is_ok()
                })
            }
            super::super::perception::PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE => {
                bm_core::compact_runtime::json::from_value::<
                    super::super::perception::PerceptionSourceAuthorizationV1,
                >(value.clone())
                .is_ok_and(|authorization| {
                    authorization.memory_space_id == scope.memory_space_id
                        && authorization.subject_id == mounted_subject_id
                        && authorization.key().is_ok_and(|expected| expected == key)
                })
            }
            super::super::perception::PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE => {
                bm_core::compact_runtime::json::from_value::<
                    super::super::perception::PerceptionHistoricalAuthorizationV1,
                >(value.clone())
                .is_ok_and(|historical| {
                    historical.source.memory_space_id == scope.memory_space_id
                        && historical.source.subject_id == mounted_subject_id
                        && historical.key().is_ok_and(|expected| expected == key)
                        && historical.validate_contract().is_ok()
                })
            }
            super::super::perception::PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE => {
                bm_core::compact_runtime::json::from_value::<
                    super::super::perception::PerceptionSourceEpisodeCountV1,
                >(value.clone())
                .is_ok_and(|count| {
                    count.memory_space_id == scope.memory_space_id
                        && count.subject_id == mounted_subject_id
                        && count.key().is_ok_and(|expected| expected == key)
                })
            }
            super::super::perception::PERCEPTION_TURN_TAINT_NAMESPACE => {
                bm_core::compact_runtime::json::from_value::<
                    super::super::perception::PerceptionTurnTaintV1,
                >(value.clone())
                .is_ok_and(|taint| {
                    taint.memory_space_id == scope.memory_space_id
                        && taint.subject_id == mounted_subject_id
                        && taint.key().is_ok_and(|expected| expected == key)
                })
            }
            AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE => {
                bm_core::compact_runtime::json::from_value::<AgentToolExperienceRevisionMaterialV4>(
                    value.clone(),
                )
                .is_ok_and(|material| {
                    material.memory_space_id == scope.memory_space_id
                        && material.owning_scope.mounted_subject_id() == mounted_subject_id
                        && material.physical_key == key
                        && material.validate_contract().accepted
                })
            }
            AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE => bm_core::compact_runtime::json::from_value::<
                AgentToolExperienceOwnerHeadV3,
            >(value.clone())
            .is_ok_and(|head| {
                head.memory_space_id == scope.memory_space_id
                    && head.owning_scope.mounted_subject_id() == mounted_subject_id
                    && head.physical_key == key
                    && head.validate_contract().accepted
            }),
            AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE => {
                bm_core::compact_runtime::json::from_value::<AgentToolExperienceScopeManifestV1>(
                    value.clone(),
                )
                .is_ok_and(|manifest| {
                    manifest.memory_space_id == scope.memory_space_id
                        && manifest.owning_scope.mounted_subject_id() == mounted_subject_id
                        && manifest.physical_key == key
                        && manifest
                            .validate_exact(
                                manifest.bindings.clone(),
                                manifest.bindings.len().max(1),
                            )
                            .is_ok()
                })
            }
            PROCEDURAL_FEEDBACK_JOB_NAMESPACE => {
                bm_core::compact_runtime::json::from_value::<ProceduralFeedbackJobV2>(value.clone())
                    .is_ok_and(|job| {
                        job.work.subject_scope().memory_space_id == scope.memory_space_id
                            && job.work.subject_scope().mounted_subject_id == mounted_subject_id
                            && job.job_id == key
                            && job.validate().is_ok()
                    })
            }
            super::super::schema::PROCEDURAL_PRODUCER_BINDING_NAMESPACE => {
                bm_core::compact_runtime::json::from_value::<
                    bm_core::memory::ProceduralProducerBindingV1,
                >(value.clone())
                .is_ok_and(|binding| {
                    binding.validate_contract()
                        && binding.spec.scope.memory_space_id == scope.memory_space_id
                        && binding.spec.scope.mounted_subject_id == mounted_subject_id
                        && binding
                            .revision_ref()
                            .is_ok_and(|reference| reference.material_key() == key)
                })
            }
            super::super::schema::PROCEDURAL_PRODUCER_HEAD_NAMESPACE => {
                bm_core::compact_runtime::json::from_value::<
                    bm_core::memory::ProceduralProducerHeadV1,
                >(value.clone())
                .is_ok_and(|head| {
                    head.validate_contract()
                        && head.scope.memory_space_id == scope.memory_space_id
                        && head.scope.mounted_subject_id == mounted_subject_id
                        && head.binding_key == key
                })
            }
            super::super::schema::PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE => {
                bm_core::compact_runtime::json::from_value::<
                    bm_core::memory::ProceduralSubjectValidityRootV1,
                >(value.clone())
                .is_ok_and(|root| {
                    root.scope.memory_space_id == scope.memory_space_id
                        && root.scope.mounted_subject_id == mounted_subject_id
                        && root.physical_key == key
                        && root
                            .validate(bm_core::memory::MAX_PROCEDURAL_SUBJECT_SCOPES)
                            .is_ok()
                })
            }
            super::super::schema::PROCEDURAL_SUBJECT_INITIALIZATION_NAMESPACE => {
                bm_core::compact_runtime::json::from_value::<
                    bm_core::memory::ProceduralSubjectInitializationV1,
                >(value.clone())
                .is_ok_and(|material| {
                    material.scope.memory_space_id == scope.memory_space_id
                        && material.scope.mounted_subject_id == mounted_subject_id
                        && material.physical_key == key
                        && material.validate().is_ok()
                })
            }
            PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE => {
                bm_core::compact_runtime::json::from_value::<ProceduralFeedbackScopeIndexV2>(
                    value.clone(),
                )
                .is_ok_and(|index| {
                    index.memory_space_id == scope.memory_space_id
                        && index.mounted_subject_id == mounted_subject_id
                        && index.scope_index_key == key
                        && index.validate().is_ok()
                        && index
                            .producer_scope()
                            .scope_index_key()
                            .is_ok_and(|scope_key| scope_key == key)
                })
            }
            PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE => {
                bm_core::compact_runtime::json::from_value::<ProceduralFeedbackApplicationLedgerV3>(
                    value.clone(),
                )
                .is_ok_and(|ledger| {
                    ledger.identity.memory_space_id == scope.memory_space_id
                        && ledger.identity.mounted_subject_id == mounted_subject_id
                        && ledger.job_id == key
                        && ledger.validate().is_ok()
                })
            }
            TRANSCRIPT_SEARCH_POSTING_NAMESPACE => bm_core::compact_runtime::json::from_value::<
                TranscriptSearchPostingPageV1,
            >(value.clone())
            .is_ok_and(|page| {
                page.memory_space_id == scope.memory_space_id
                    && page.mounted_subject_id == mounted_subject_id
                    && search_posting_key(
                        &page.memory_space_id,
                        &page.mounted_subject_id,
                        &page.term_digest,
                        page.page_id,
                    ) == key
            }),
            TRANSCRIPT_SEARCH_ROOT_NAMESPACE => bm_core::compact_runtime::json::from_value::<
                TranscriptSearchPostingRootV1,
            >(value.clone())
            .is_ok_and(|root| {
                root.validate().is_ok()
                    && root.memory_space_id == scope.memory_space_id
                    && root.mounted_subject_id == mounted_subject_id
                    && search_root_key(
                        &root.memory_space_id,
                        &root.mounted_subject_id,
                        &root.term_digest,
                    ) == key
            }),
            TRANSCRIPT_SEARCH_MESSAGE_MANIFEST_NAMESPACE => {
                bm_core::compact_runtime::json::from_value::<TranscriptMessageSearchManifestV1>(
                    value.clone(),
                )
                .is_ok_and(|manifest| {
                    manifest.validate().is_ok()
                        && manifest.locator.key.memory_space_id == scope.memory_space_id
                        && manifest.locator.mounted_subject_id == mounted_subject_id
                        && search_message_manifest_key(&manifest.locator) == key
                })
            }
            "memory_facet_indexes" => {
                bm_core::compact_runtime::json::from_value::<MemoryFacetIndexDoc>(value.clone())
                    .is_ok_and(|facet| {
                        let owner_scope_id = match facet.owner_ref.owner_plane {
                            GovernedMemoryOwnerPlane::LongTerm => long_term_owner_id,
                            GovernedMemoryOwnerPlane::EvidenceDocument => mounted_subject_id,
                            _ => return false,
                        };
                        facet.memory_space_id == scope.memory_space_id
                            && facet
                                .subject_ids
                                .iter()
                                .any(|subject| subject == owner_scope_id)
                            && scoped_memory_facet_owner_storage_key(
                                &facet.memory_space_id,
                                owner_scope_id,
                                &facet.owner_ref,
                            )
                            .is_ok_and(|expected| expected == key)
                    })
            }
            MEMORY_FACET_POSTING_NAMESPACE => {
                value.get("memory_space_id").and_then(Value::as_str)
                    == Some(scope.memory_space_id.as_str())
                    && matches!(
                        value.get("subject_id").and_then(Value::as_str),
                        Some(subject_id)
                            if subject_id == mounted_subject_id || subject_id == long_term_owner_id
                    )
            }
            _ => return None,
        };
    Some(matched)
}

pub(crate) fn validate_visual_archive_import_against_live(
    request: &crate::StoreScopedProjectionReplaceRequest,
    mut read_json: impl FnMut(&str, &str) -> Result<Option<Value>>,
) -> Result<()> {
    use crate::store_internal::perception::{
        perception_source_fence_key, PerceptionEpisodeEvidenceV1,
        PerceptionHistoricalAuthorizationV1, PerceptionSourceAuthorizationV1,
        PerceptionSourceFenceV1, PerceptionSourceRetentionBanV1, PERCEPTION_EPISODE_NAMESPACE,
        PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE, PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE,
        PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE, PERCEPTION_SOURCE_FENCE_NAMESPACE,
        PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE,
    };
    for document in &request.json_docs {
        if document.namespace != PERCEPTION_EPISODE_NAMESPACE {
            continue;
        }
        let episode: PerceptionEpisodeEvidenceV1 =
            bm_core::compact_runtime::json::from_value(document.value.clone())
                .map_err(|error| Error::config("visual_archive_import", error.to_string()))?;
        episode.validate_contract()?;
        if episode.key()? != document.key
            || episode.memory_space_id != request.scope.memory_space_id
            || request.scope.mounted_subject_id() != Some(episode.subject_id.as_str())
        {
            return Err(Error::config(
                "visual_archive_import",
                "episode differs from exact archive subject scope",
            ));
        }
        let historical_doc = request
            .json_docs
            .iter()
            .find(|candidate| {
                candidate.namespace == PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE
                    && candidate.key == document.key
            })
            .ok_or_else(|| {
                Error::config(
                    "visual_archive_import",
                    "episode lacks historical-only source authorization",
                )
            })?;
        let historical: PerceptionHistoricalAuthorizationV1 =
            bm_core::compact_runtime::json::from_value(historical_doc.value.clone())
                .map_err(|error| Error::config("visual_archive_import", error.to_string()))?;
        historical.validate_episode(&episode)?;
        if read_json(PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE, &document.key)?.is_some() {
            return Err(Error::config(
                "visual_archive_import",
                "local deletion tombstone forbids restoring a visual episode",
            ));
        }
        let identity_key = perception_source_fence_key(
            &episode.memory_space_id,
            &episode.subject_id,
            episode.relationship_id.as_deref(),
            &episode.source,
        )?;
        if let Some(value) = read_json(PERCEPTION_SOURCE_FENCE_NAMESPACE, &identity_key)? {
            let fence: PerceptionSourceFenceV1 = bm_core::compact_runtime::json::from_value(value)
                .map_err(|error| Error::config("visual_archive_import", error.to_string()))?;
            fence.validate_contract()?;
            if fence.key()? != identity_key {
                return Err(Error::config(
                    "visual_archive_import",
                    "local source fence differs from archive identity",
                ));
            }
        }
        if let Some(value) = read_json(PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE, &identity_key)? {
            let ban: PerceptionSourceRetentionBanV1 =
                bm_core::compact_runtime::json::from_value(value)
                    .map_err(|error| Error::config("visual_archive_import", error.to_string()))?;
            ban.validate_contract()?;
            if ban.key()? != identity_key {
                return Err(Error::config(
                    "visual_archive_import",
                    "local source ban differs from archive identity",
                ));
            }
            return Err(Error::config(
                "visual_archive_import",
                "local source ban forbids restoring a visual episode",
            ));
        }
        if let Some(value) = read_json(PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE, &identity_key)? {
            let authorization: PerceptionSourceAuthorizationV1 =
                bm_core::compact_runtime::json::from_value(value)
                    .map_err(|error| Error::config("visual_archive_import", error.to_string()))?;
            authorization.validate_contract()?;
            if authorization.key()? != identity_key
                || episode.retention_ceiling > authorization.retention_ceiling
            {
                return Err(Error::config(
                    "visual_archive_import",
                    "current source authorization is stricter than archive episode",
                ));
            }
        }
    }
    Ok(())
}

pub fn read_governed_evidence_exact_in_session(
    session: &mut dyn StoreImmutableReadSession,
    request: &StoreGovernedEvidenceExactReadRequest,
) -> Result<StoreGovernedEvidenceExactReadResult> {
    let stage = "governed_evidence_exact_read";
    if request.memory_space_id.trim().is_empty()
        || request.mounted_subject_id.trim().is_empty()
        || request.memory_space_id != request.memory_space_id.trim()
        || request.mounted_subject_id != request.mounted_subject_id.trim()
    {
        return Err(Error::config(stage, "exact read scope is not canonical"));
    }
    let mut requested_owner_keys = request.owner_keys.clone();
    if requested_owner_keys
        .iter()
        .any(|key| key.trim().is_empty() || key != key.trim())
    {
        return Err(Error::config(
            stage,
            "exact read owner key is not canonical",
        ));
    }
    requested_owner_keys.compact_sort();
    if requested_owner_keys
        .windows(2)
        .any(|pair| pair[0] == pair[1])
    {
        return Err(Error::config(
            stage,
            "exact read owner keys contain duplicates",
        ));
    }

    let manifest_key = governed_evidence_source_claim_manifest_key(
        &request.memory_space_id,
        &request.mounted_subject_id,
    )?;
    let manifest_address = (
        GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE.to_string(),
        manifest_key.clone(),
    );
    let manifest_read =
        read_json_known_keys_exact(session, std::slice::from_ref(&manifest_address), stage)?
            .into_iter()
            .next()
            .ok_or_else(|| Error::config(stage, "manifest address was not returned explicitly"))?;
    let manifest = manifest_read
        .value
        .as_ref()
        .map(|value| {
            bm_core::compact_runtime::json::from_value::<GovernedEvidenceSourceClaimManifest>(
                value.clone(),
            )
            .map_err(|error| Error::config(stage, format!("manifest decode failed: {error}")))
        })
        .transpose()?;
    let Some(manifest) = manifest else {
        if request.allow_missing_manifest_for_empty_scope {
            let receipt = session.receipt()?;
            return Ok(StoreGovernedEvidenceExactReadResult {
                manifest: None,
                reads: requested_owner_keys
                    .into_iter()
                    .map(|owner_key| StoreGovernedEvidenceOwnerClaimRead {
                        owner_key,
                        owner: None,
                        claim_key: None,
                        claim: None,
                    })
                    .collect(),
                scope_index: StoreGovernedEvidenceScopeIndexReceipt::default(),
                entry_count: receipt.entry_count,
                json_bytes: receipt.json_bytes,
                blob_bytes: receipt.blob_bytes,
                receipt,
            });
        }
        return Err(Error::config(
            stage,
            "governed evidence manifest is missing",
        ));
    };
    manifest.validate_exact(
        &request.memory_space_id,
        &request.mounted_subject_id,
        manifest.owner_claim_bindings.clone(),
        usize::MAX,
    )?;
    let scope_index = StoreGovernedEvidenceScopeIndexReceipt {
        owner_count: manifest.owner_count,
        claim_count: manifest.claim_count,
        owner_keys_digest: manifest.owner_keys_digest.clone(),
        claim_keys_digest: manifest.claim_keys_digest.clone(),
    };
    if request.include_all_manifest_bindings {
        requested_owner_keys = manifest.owner_keys.clone();
    }

    let manifested_owner_keys = requested_owner_keys
        .iter()
        .filter(|owner_key| manifest.binding_for_owner(owner_key).is_some())
        .cloned()
        .collect::<Vec<_>>();
    let owner_addresses = manifested_owner_keys
        .iter()
        .map(|key| {
            (
                GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.to_string(),
                key.clone(),
            )
        })
        .collect::<Vec<_>>();
    let owner_reads = read_json_known_keys_exact(session, &owner_addresses, stage)?;
    let owner_values = owner_reads
        .into_iter()
        .map(|read| (read.key, read.value))
        .collect_btree_map();
    let claim_addresses = manifested_owner_keys
        .iter()
        .filter_map(|owner_key| manifest.binding_for_owner(owner_key))
        .map(|binding| {
            (
                GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE.to_string(),
                binding.claim_physical_key.clone(),
            )
        })
        .collect::<Vec<_>>();
    let claim_reads = read_json_known_keys_exact(session, &claim_addresses, stage)?;
    let claim_values = claim_reads
        .into_iter()
        .map(|read| (read.key, read.value))
        .collect_btree_map();
    let mut reads = Vec::with_capacity(requested_owner_keys.len());
    for owner_key in requested_owner_keys {
        let Some(binding) = manifest.binding_for_owner(&owner_key) else {
            reads.push(StoreGovernedEvidenceOwnerClaimRead {
                owner_key,
                owner: None,
                claim_key: None,
                claim: None,
            });
            continue;
        };
        let owner_value = owner_values
            .get(&owner_key)
            .and_then(Option::as_ref)
            .ok_or_else(|| Error::config(stage, "manifested evidence owner is missing"))?;
        let claim_value = claim_values
            .get(&binding.claim_physical_key)
            .and_then(Option::as_ref)
            .ok_or_else(|| Error::config(stage, "manifested evidence claim is missing"))?;
        let owner = bm_core::compact_runtime::json::from_value::<GovernedEvidenceDocument>(
            owner_value.clone(),
        )
        .map_err(|error| Error::config(stage, format!("owner decode failed: {error}")))?;
        let claim = bm_core::compact_runtime::json::from_value::<GovernedEvidenceSourceRef>(
            claim_value.clone(),
        )
        .map_err(|error| Error::config(stage, format!("claim decode failed: {error}")))?;
        validate_governed_evidence_document(&owner)
            .map_err(|error| Error::config(stage, format!("owner invalid: {error:?}")))?;
        validate_governed_evidence_source_ref(&owner, &claim)
            .map_err(|error| Error::config(stage, format!("claim invalid: {error:?}")))?;
        let actual_binding =
            GovernedEvidenceOwnerClaimBinding::from_document_claim(&owner, &claim)?;
        if &actual_binding != binding
            || owner.physical_key != owner_key
            || governed_evidence_source_ref_from_document(&owner)?.physical_key
                != binding.claim_physical_key
        {
            return Err(Error::config(
                stage,
                "owner or claim revision/content binding does not match manifest",
            ));
        }
        reads.push(StoreGovernedEvidenceOwnerClaimRead {
            owner_key,
            owner: Some(owner_value.clone()),
            claim_key: Some(binding.claim_physical_key.clone()),
            claim: Some(claim_value.clone()),
        });
    }
    let receipt = session.receipt()?;
    Ok(StoreGovernedEvidenceExactReadResult {
        manifest: Some(manifest),
        reads,
        scope_index,
        entry_count: receipt.entry_count,
        json_bytes: receipt.json_bytes,
        blob_bytes: receipt.blob_bytes,
        receipt,
    })
}

pub(super) fn append_thick_scoped_projection_addresses(
    namespace: &str,
    key: &str,
    value: &serde_json::Value,
    scope: &crate::StoreScopedProjectionScope,
    namespaces: &BTreeSet<&str>,
    addresses: &mut BTreeSet<(String, String)>,
) -> Result<bool> {
    match namespace {
        MEMORY_FACET_POSTING_NAMESPACE if value.get("posting_revisions").is_some() => {
            let manifest = bm_core::compact_runtime::json::from_value::<MemoryFacetIndexManifest>(
                value.clone(),
            )
            .map_err(|error| {
                Error::config(
                    "store_scoped_projection",
                    format!("facet manifest: {error}"),
                )
            })?;
            let mounted_subject_id = scope.mounted_subject_id().ok_or_else(|| {
                Error::config(
                    "store_scoped_projection",
                    "facet manifests require a mounted subject projection",
                )
            })?;
            if manifest.memory_space_id != scope.memory_space_id
                || (manifest.subject_id != scope.memory_space_id
                    && manifest.subject_id != mounted_subject_id)
                || !memory_facet_manifest_key(&manifest.memory_space_id, &manifest.subject_id)
                    .is_ok_and(|expected| expected == key)
            {
                return Err(Error::config(
                    "store_scoped_projection",
                    "facet manifest differs from the exact MemorySpace or mounted-subject lane",
                ));
            }
            for posting in manifest.posting_revisions {
                addresses.insert((
                    MEMORY_FACET_POSTING_NAMESPACE.to_string(),
                    posting.posting_key,
                ));
            }
            if namespaces.contains("memory_facet_indexes") {
                for owner in manifest.owner_versions {
                    let expected_scope_id = match owner.owner_ref.owner_plane {
                        GovernedMemoryOwnerPlane::LongTerm => scope.memory_space_id.as_str(),
                        GovernedMemoryOwnerPlane::EvidenceDocument => mounted_subject_id,
                        _ => {
                            return Err(Error::config(
                                "store_scoped_projection",
                                "facet manifest contains an unsupported owner plane",
                            ))
                        }
                    };
                    if manifest.subject_id != expected_scope_id {
                        return Err(Error::config(
                            "store_scoped_projection",
                            "facet manifest owner plane differs from its canonical owner lane",
                        ));
                    }
                    addresses.insert((
                        "memory_facet_indexes".to_string(),
                        scoped_memory_facet_owner_storage_key(
                            &scope.memory_space_id,
                            expected_scope_id,
                            &owner.owner_ref,
                        )
                        .map_err(|error| {
                            Error::config("store_scoped_projection", error.to_string())
                        })?,
                    ));
                }
            }
            Ok(true)
        }
        "memory_graph_manifests" => {
            let manifest = bm_core::compact_runtime::json::from_value::<MemoryGraphScopeManifest>(
                value.clone(),
            )
            .map_err(|error| {
                Error::config(
                    "store_scoped_projection",
                    format!("graph manifest: {error}"),
                )
            })?;
            for (dependency_namespace, dependencies) in [
                ("memory_graph_node_memberships", manifest.node_memberships),
                ("memory_graph_edge_memberships", manifest.edge_memberships),
                (
                    "memory_graph_backlink_memberships",
                    manifest.backlink_memberships,
                ),
                ("memory_graph_indexes", manifest.recall_indexes),
            ] {
                if namespaces.contains(dependency_namespace) {
                    addresses.extend(dependencies.into_iter().map(|dependency| {
                        (dependency_namespace.to_string(), dependency.storage_key)
                    }));
                }
            }
            if namespaces.contains("memory_graph_revisions") {
                addresses.insert((
                    "memory_graph_revisions".to_string(),
                    manifest.revision.storage_key,
                ));
            }
            Ok(true)
        }
        GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE => {
            let manifest = bm_core::compact_runtime::json::from_value::<
                GovernedEvidenceSourceClaimManifest,
            >(value.clone())
            .map_err(|error| {
                Error::config(
                    "store_scoped_projection",
                    format!("evidence manifest: {error}"),
                )
            })?;
            if namespaces.contains(GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE) {
                addresses.extend(
                    manifest
                        .owner_keys
                        .into_iter()
                        .map(|key| (GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.to_string(), key)),
                );
            }
            if namespaces.contains(GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE) {
                addresses.extend(
                    manifest
                        .claim_keys
                        .into_iter()
                        .map(|key| (GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE.to_string(), key)),
                );
            }
            Ok(true)
        }
        _ => Ok(false),
    }
}

pub(crate) fn scoped_long_term_addresses_from_facet_docs(
    scoped_json: &BTreeMap<(String, String), Value>,
    scope: &crate::StoreScopedProjectionScope,
) -> Result<Vec<(String, String)>> {
    let mut addresses = BTreeSet::new();
    if scope.mounted_subject_id().is_none() {
        return Ok(Vec::new());
    }
    let long_term_owner_id = scope.memory_space_id.as_str();
    for ((namespace, key), value) in scoped_json {
        if namespace != "memory_facet_indexes"
            || !json_document_matches_scoped_projection(namespace, key, value, scope)
        {
            continue;
        }
        let facet: MemoryFacetIndexDoc = bm_core::compact_runtime::json::from_value(value.clone())
            .map_err(|error| {
                Error::config(
                    "store_scoped_projection",
                    format!("facet owner decode: {error}"),
                )
            })?;
        let expected_key = bm_core::memory::scoped_memory_facet_owner_storage_key(
            &scope.memory_space_id,
            long_term_owner_id,
            &facet.owner_ref,
        )
        .map_err(|error| {
            Error::config(
                "store_scoped_projection",
                format!("facet owner key: {error:?}"),
            )
        })?;
        if facet.schema_version != bm_core::memory::MEMORY_FACET_SCHEMA_VERSION
            || facet.memory_space_id != scope.memory_space_id
            || !facet
                .subject_ids
                .iter()
                .any(|subject| subject == long_term_owner_id)
            || key != &expected_key
        {
            return Err(Error::config(
                "store_scoped_projection",
                "facet-derived owner address is not canonically bound to the projection scope",
            ));
        }
        if facet.owner_ref.owner_plane == GovernedMemoryOwnerPlane::LongTerm {
            addresses.insert((
                "long_term".to_string(),
                scoped_long_term_memory_storage_key(
                    &scope.memory_space_id,
                    &facet.owner_ref.owner_id,
                )?,
            ));
        }
    }
    Ok(addresses.into_iter().collect())
}
