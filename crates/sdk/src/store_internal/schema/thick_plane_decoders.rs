use super::*;
use crate::store_internal::perception::{
    PerceptionEpisodeEvidenceV1, PerceptionEpisodeTombstoneV1, PerceptionHistoricalAuthorizationV1,
    PerceptionSourceAuthorizationV1, PerceptionSourceEpisodeCountV1, PerceptionSourceFenceV1,
    PerceptionSourceRetentionBanV1, PerceptionTurnTaintV1,
};

pub(super) fn validate_thick_plane_decoder(
    decoder: StoreJsonDecoderKind,
    key: &str,
    value: &serde_json::Value,
    invalid: impl Fn(String) -> Error + Copy,
) -> Result<()> {
    match decoder {
        StoreJsonDecoderKind::PerceptionEpisodeEvidence => {
            let episode = decode_json::<PerceptionEpisodeEvidenceV1>(value, invalid)?;
            episode
                .validate_contract()
                .map_err(|error| invalid(error.to_string()))?;
            if episode.key().map_err(|error| invalid(error.to_string()))? != key {
                return Err(invalid("perception episode owner key mismatch".into()));
            }
            Ok(())
        }
        StoreJsonDecoderKind::PerceptionEpisodeTombstone => {
            let tombstone = decode_json::<PerceptionEpisodeTombstoneV1>(value, invalid)?;
            tombstone
                .validate_contract()
                .map_err(|error| invalid(error.to_string()))?;
            if tombstone
                .key()
                .map_err(|error| invalid(error.to_string()))?
                != key
            {
                return Err(invalid("perception episode tombstone key mismatch".into()));
            }
            Ok(())
        }
        StoreJsonDecoderKind::PerceptionSourceDependents => {
            let root =
                decode_json::<bm_core::memory::PerceptionSourceDependentsRootV1>(value, invalid)?;
            root.validate_contract()
                .map_err(|error| invalid(error.to_string()))?;
            let expected = crate::store_internal::perception::perception_episode_storage_key(
                &root.source.memory_space_id,
                &root.source.subject_id,
                &root.source.source,
                &root.source.episode_id,
            )
            .map_err(|error| invalid(error.to_string()))?;
            if expected != key {
                return Err(invalid("perception dependents root key mismatch".into()));
            }
            Ok(())
        }
        StoreJsonDecoderKind::PerceptionTurnTaint => {
            let taint = decode_json::<PerceptionTurnTaintV1>(value, invalid)?;
            taint
                .validate_contract()
                .map_err(|error| invalid(error.to_string()))?;
            if taint.key().map_err(|error| invalid(error.to_string()))? != key {
                return Err(invalid("perception turn taint key mismatch".into()));
            }
            Ok(())
        }
        StoreJsonDecoderKind::PerceptionSourceFence => {
            let fence = decode_json::<PerceptionSourceFenceV1>(value, invalid)?;
            fence
                .validate_contract()
                .map_err(|error| invalid(error.to_string()))?;
            if fence.key().map_err(|error| invalid(error.to_string()))? != key {
                return Err(invalid("perception source fence key mismatch".into()));
            }
            Ok(())
        }
        StoreJsonDecoderKind::PerceptionSourceAuthorization => {
            let authorization = decode_json::<PerceptionSourceAuthorizationV1>(value, invalid)?;
            authorization
                .validate_contract()
                .map_err(|error| invalid(error.to_string()))?;
            if authorization
                .key()
                .map_err(|error| invalid(error.to_string()))?
                != key
            {
                return Err(invalid(
                    "perception source authorization key mismatch".into(),
                ));
            }
            Ok(())
        }
        StoreJsonDecoderKind::PerceptionHistoricalAuthorization => {
            let historical = decode_json::<PerceptionHistoricalAuthorizationV1>(value, invalid)?;
            historical
                .validate_contract()
                .map_err(|error| invalid(error.to_string()))?;
            if historical
                .key()
                .map_err(|error| invalid(error.to_string()))?
                != key
            {
                return Err(invalid(
                    "perception historical authorization key mismatch".into(),
                ));
            }
            Ok(())
        }
        StoreJsonDecoderKind::PerceptionSourceRetentionBan => {
            let ban = decode_json::<PerceptionSourceRetentionBanV1>(value, invalid)?;
            ban.validate_contract()
                .map_err(|error| invalid(error.to_string()))?;
            if ban.key().map_err(|error| invalid(error.to_string()))? != key {
                return Err(invalid(
                    "perception source retention ban key mismatch".into(),
                ));
            }
            Ok(())
        }
        StoreJsonDecoderKind::PerceptionSourceEpisodeCount => {
            let count = decode_json::<PerceptionSourceEpisodeCountV1>(value, invalid)?;
            count
                .validate_contract()
                .map_err(|error| invalid(error.to_string()))?;
            if count.key().map_err(|error| invalid(error.to_string()))? != key {
                return Err(invalid(
                    "perception source episode count key mismatch".into(),
                ));
            }
            Ok(())
        }
        StoreJsonDecoderKind::MemoryFacetIndex => {
            require_exact_object_fields(
                value,
                &[
                    "owner_ref",
                    "schema_version",
                    "owner_revision",
                    "facet_index_revision",
                    "memory_space_id",
                    "subject_ids",
                    "privacy",
                    "status",
                    "exact_facets",
                    "expanded_facets",
                    "canonical_evidence_refs",
                    "updated_at",
                ],
                invalid,
            )?;
            let facet = decode_json::<MemoryFacetIndexDoc>(value, invalid)?;
            let key_matches_subject = facet.subject_ids.iter().any(|subject_id| {
                scoped_memory_facet_owner_storage_key(
                    &facet.memory_space_id,
                    subject_id,
                    &facet.owner_ref,
                )
                .is_ok_and(|expected| expected == key)
            });
            if facet.schema_version == 0
                || facet.owner_revision == 0
                || facet.facet_index_revision == 0
                || facet.updated_at == 0
                || facet.subject_ids.is_empty()
                || facet.subject_ids.windows(2).any(|pair| pair[0] >= pair[1])
                || !key_matches_subject
            {
                return Err(invalid(
                    "memory facet owner structure or physical key mismatch".to_string(),
                ));
            }
            Ok(())
        }
        StoreJsonDecoderKind::MemoryFacetPosting => {
            if value.get("posting_revisions").is_some() {
                require_exact_object_fields(
                    value,
                    &[
                        "schema_version",
                        "memory_space_id",
                        "subject_id",
                        "owner_doc_count",
                        "posting_doc_count",
                        "revision",
                        "owner_versions",
                        "posting_revisions",
                    ],
                    invalid,
                )?;
                let manifest = decode_json::<MemoryFacetIndexManifest>(value, invalid)?;
                if manifest.schema_version == 0
                    || manifest.revision == 0
                    || manifest.owner_doc_count != manifest.owner_versions.len()
                    || manifest.posting_doc_count != manifest.posting_revisions.len()
                    || manifest
                        .owner_versions
                        .windows(2)
                        .any(|pair| pair[0] >= pair[1])
                    || manifest
                        .posting_revisions
                        .windows(2)
                        .any(|pair| pair[0] >= pair[1])
                    || memory_facet_manifest_key(&manifest.memory_space_id, &manifest.subject_id)
                        .ok()
                        .as_deref()
                        != Some(key)
                {
                    return Err(invalid(
                        "memory facet manifest structure or physical key mismatch".to_string(),
                    ));
                }
            } else {
                require_exact_object_fields(
                    value,
                    &[
                        "schema_version",
                        "memory_space_id",
                        "subject_id",
                        "posting_key",
                        "revision",
                        "owner_versions",
                    ],
                    invalid,
                )?;
                let posting = decode_json::<MemoryFacetPostingDoc>(value, invalid)?;
                if posting.schema_version == 0
                    || posting.revision == 0
                    || posting.posting_key != key
                    || posting
                        .owner_versions
                        .windows(2)
                        .any(|pair| pair[0] >= pair[1])
                {
                    return Err(invalid(
                        "memory facet posting structure or physical key mismatch".to_string(),
                    ));
                }
            }
            Ok(())
        }
        StoreJsonDecoderKind::MemoryGraphNode => {
            require_exact_object_fields(
                value,
                &["node_id", "kind", "label", "evidence_refs"],
                invalid,
            )?;
            let node = decode_json::<MemoryGraphNode>(value, invalid)?;
            if !node.validate_contract().accepted {
                return Err(invalid("memory graph node contract is invalid".to_string()));
            }
            Ok(())
        }
        StoreJsonDecoderKind::MemoryGraphEdge => {
            require_exact_object_fields(
                value,
                &[
                    "edge_id",
                    "kind",
                    "from_node_id",
                    "to_node_id",
                    "validity",
                    "evidence_refs",
                ],
                invalid,
            )?;
            let edge = decode_json::<MemoryGraphEdge>(value, invalid)?;
            if !edge.validate_contract().accepted {
                return Err(invalid("memory graph edge contract is invalid".to_string()));
            }
            Ok(())
        }
        StoreJsonDecoderKind::MemoryGraphBacklink => {
            require_exact_object_fields(
                value,
                &["source_kind", "source_id", "fingerprint"],
                invalid,
            )?;
            let backlink = decode_json::<EvidenceBacklink>(value, invalid)?;
            if !canonical_nonempty(&backlink.source_kind)
                || !canonical_nonempty(&backlink.source_id)
                || !canonical_nonempty(&backlink.fingerprint)
            {
                return Err(invalid(
                    "memory graph backlink structure is invalid".to_string(),
                ));
            }
            Ok(())
        }
        StoreJsonDecoderKind::MemoryGraphRecallIndex => {
            require_exact_object_fields(
                value,
                &[
                    "schema_version",
                    "owner",
                    "index_id",
                    "index_key",
                    "memory_space_id",
                    "mounted_subject_id",
                    "scope_digest",
                    "owner_ref",
                    "owner_candidate_id",
                    "owner_revision",
                    "source_anchor_node_ids",
                    "manifest_generation",
                    "graph_revision",
                    "node_memberships",
                    "edge_memberships",
                    "backlink_memberships",
                    "node_count",
                    "edge_count",
                    "backlink_count",
                    "dependency_digest",
                ],
                invalid,
            )?;
            let index = decode_json::<MemoryGraphRecallIndexDoc>(value, invalid)?;
            if index.schema_version != MEMORY_GRAPH_SCHEMA_VERSION
                || index.index_key != key
                || index.owner_revision == 0
                || index.manifest_generation == 0
                || index.scope_digest
                    != memory_graph_scope_digest(&index.memory_space_id, &index.mounted_subject_id)
                || index.node_count != index.node_memberships.len()
                || index.edge_count != index.edge_memberships.len()
                || index.backlink_count != index.backlink_memberships.len()
            {
                return Err(invalid(
                    "memory graph recall index structure or physical key mismatch".to_string(),
                ));
            }
            Ok(())
        }
        StoreJsonDecoderKind::MemoryGraphRevision => {
            require_exact_object_fields(
                value,
                &[
                    "schema_version",
                    "memory_space_id",
                    "mounted_subject_id",
                    "scope_digest",
                    "manifest_generation",
                    "graph_revision",
                    "revision_key",
                    "node_count",
                    "edge_count",
                    "backlink_count",
                    "index_count",
                    "dependency_digest",
                ],
                invalid,
            )?;
            let revision = decode_json::<MemoryGraphRevisionDoc>(value, invalid)?;
            if revision.schema_version != MEMORY_GRAPH_SCHEMA_VERSION
                || revision.revision_key != key
                || revision.manifest_generation == 0
                || revision.scope_digest
                    != memory_graph_scope_digest(
                        &revision.memory_space_id,
                        &revision.mounted_subject_id,
                    )
            {
                return Err(invalid(
                    "memory graph revision structure or physical key mismatch".to_string(),
                ));
            }
            Ok(())
        }
        StoreJsonDecoderKind::MemoryGraphManifest => {
            require_exact_object_fields(
                value,
                &[
                    "schema_version",
                    "memory_space_id",
                    "mounted_subject_id",
                    "scope_digest",
                    "manifest_generation",
                    "graph_revision",
                    "node_count",
                    "edge_count",
                    "backlink_count",
                    "index_count",
                    "node_memberships",
                    "edge_memberships",
                    "backlink_memberships",
                    "recall_indexes",
                    "revision",
                    "dependency_digest",
                ],
                invalid,
            )?;
            let manifest = decode_json::<MemoryGraphScopeManifest>(value, invalid)?;
            let validation = validate_memory_graph_scope_manifest(&manifest);
            if !validation.verified
                || memory_graph_scope_manifest_key(
                    &manifest.memory_space_id,
                    &manifest.mounted_subject_id,
                ) != key
            {
                return Err(invalid(format!(
                    "memory graph manifest contract or physical key mismatch: {:?}",
                    validation.failures
                )));
            }
            Ok(())
        }
        StoreJsonDecoderKind::MemoryGraphNodeMembership => {
            validate_memory_graph_membership::<MemoryGraphNodeMembership>(
                value,
                key,
                "membership_key",
                &[
                    "schema_version",
                    "memory_space_id",
                    "mounted_subject_id",
                    "scope_digest",
                    "manifest_generation",
                    "graph_revision",
                    "membership_key",
                    "node_id",
                    "document_key",
                    "document_digest",
                    "owner_ref",
                    "owner_revision",
                    "index_key",
                    "backlink_membership_keys",
                    "dependency_digest",
                ],
                invalid,
            )
        }
        StoreJsonDecoderKind::MemoryGraphEdgeMembership => {
            validate_memory_graph_membership::<MemoryGraphEdgeMembership>(
                value,
                key,
                "membership_key",
                &[
                    "schema_version",
                    "memory_space_id",
                    "mounted_subject_id",
                    "scope_digest",
                    "manifest_generation",
                    "graph_revision",
                    "membership_key",
                    "edge_id",
                    "document_key",
                    "document_digest",
                    "from_node_membership_key",
                    "to_node_membership_key",
                    "backlink_membership_keys",
                    "dependency_digest",
                ],
                invalid,
            )
        }
        StoreJsonDecoderKind::MemoryGraphBacklinkMembership => {
            validate_memory_graph_membership::<MemoryGraphBacklinkMembership>(
                value,
                key,
                "membership_key",
                &[
                    "schema_version",
                    "memory_space_id",
                    "mounted_subject_id",
                    "scope_digest",
                    "manifest_generation",
                    "graph_revision",
                    "membership_key",
                    "backlink_key",
                    "document_key",
                    "document_digest",
                    "node_membership_keys",
                    "edge_membership_keys",
                    "index_keys",
                    "dependency_digest",
                ],
                invalid,
            )
        }
        StoreJsonDecoderKind::GovernedEvidenceDocument => {
            require_exact_object_fields(
                value,
                &[
                    "schema_version",
                    "physical_key",
                    "memory_space_id",
                    "mounted_subject_id",
                    "document_id",
                    "scope",
                    "collection_id",
                    "logical_document_id",
                    "part_index",
                    "part_count",
                    "valid_from",
                    "valid_until",
                    "source_kind",
                    "source_locator",
                    "canonical_evidence_group",
                    "evidence_family_group",
                    "source_revision",
                    "owner_incarnation",
                    "owner_revision",
                    "body",
                    "chunks",
                    "content_digest",
                    "authority",
                    "privacy",
                    "observed_at",
                    "created_at",
                    "updated_at",
                ],
                invalid,
            )?;
            let document = decode_json::<GovernedEvidenceDocument>(value, invalid)?;
            if validate_governed_evidence_document(&document).is_err()
                || document.schema_version != GOVERNED_EVIDENCE_DOCUMENT_SCHEMA_VERSION
                || document.physical_key != key
                || scoped_governed_evidence_document_key(
                    &document.memory_space_id,
                    &document.document_id,
                )
                .ok()
                .as_deref()
                    != Some(key)
            {
                return Err(invalid(
                    "governed evidence document contract or physical key mismatch".to_string(),
                ));
            }
            Ok(())
        }
        StoreJsonDecoderKind::AgentToolExperienceRevisionMaterial => {
            let material = decode_json::<AgentToolExperienceRevisionMaterialV4>(value, invalid)?;
            if !material.validate_contract().accepted || material.physical_key != key {
                return Err(invalid(
                    "Agent Tool experience material contract or physical key mismatch".to_string(),
                ));
            }
            Ok(())
        }
        StoreJsonDecoderKind::AgentToolExperienceOwnerHead => {
            let head = decode_json::<AgentToolExperienceOwnerHeadV3>(value, invalid)?;
            if !head.validate_contract().accepted || head.physical_key != key {
                return Err(invalid(
                    "Agent Tool experience head contract or physical key mismatch".to_string(),
                ));
            }
            Ok(())
        }
        StoreJsonDecoderKind::AgentToolExperienceScopeManifest => {
            let manifest = decode_json::<AgentToolExperienceScopeManifestV1>(value, invalid)?;
            if manifest.physical_key != key {
                return Err(invalid(
                    "Agent Tool experience manifest physical key mismatch".to_string(),
                ));
            }
            manifest
                .validate_exact(manifest.bindings.clone(), usize::MAX)
                .map_err(|error| invalid(error.to_string()))
        }
        StoreJsonDecoderKind::ProceduralFeedbackJob => {
            let job = decode_json::<ProceduralFeedbackJobV2>(value, invalid)?;
            if job.job_id != key || job.validate().is_err() {
                return Err(invalid(
                    "procedural feedback job contract or physical key mismatch".to_string(),
                ));
            }
            Ok(())
        }
        StoreJsonDecoderKind::ProceduralProducerBinding => {
            let binding =
                decode_json::<bm_core::memory::ProceduralProducerBindingV1>(value, invalid)?;
            if !binding.validate_contract()
                || !binding
                    .revision_ref()
                    .is_ok_and(|reference| reference.material_key() == key)
            {
                return Err(invalid(
                    "producer binding contract or physical key mismatch".to_owned(),
                ));
            }
            Ok(())
        }
        StoreJsonDecoderKind::ProceduralProducerHead => {
            let head = decode_json::<bm_core::memory::ProceduralProducerHeadV1>(value, invalid)?;
            if !head.validate_contract() || head.binding_key != key {
                return Err(invalid(
                    "producer head contract or physical key mismatch".to_owned(),
                ));
            }
            Ok(())
        }
        StoreJsonDecoderKind::ProceduralSourceDependents => {
            let root =
                decode_json::<bm_core::memory::ProceduralSourceDependentsRootV1>(value, invalid)?;
            if root.physical_key != key || root.validate().is_err() {
                return Err(invalid("invalid source dependents root".to_owned()));
            }
            Ok(())
        }
        StoreJsonDecoderKind::ProceduralSubjectValidity => {
            let root =
                decode_json::<bm_core::memory::ProceduralSubjectValidityRootV1>(value, invalid)?;
            if root.physical_key != key
                || root
                    .validate(bm_core::memory::MAX_PROCEDURAL_SUBJECT_SCOPES)
                    .is_err()
            {
                return Err(invalid(
                    "procedural subject root contract or physical key mismatch".to_owned(),
                ));
            }
            Ok(())
        }
        StoreJsonDecoderKind::ProceduralSubjectInitialization => {
            let material =
                decode_json::<bm_core::memory::ProceduralSubjectInitializationV1>(value, invalid)?;
            if material.physical_key != key || material.validate().is_err() {
                return Err(invalid(
                    "procedural initialization contract or physical key mismatch".to_owned(),
                ));
            }
            Ok(())
        }
        StoreJsonDecoderKind::ProceduralFeedbackScopeIndex => {
            let index = decode_json::<ProceduralFeedbackScopeIndexV2>(value, invalid)?;
            if index.scope_index_key != key || index.validate().is_err() {
                return Err(invalid(
                    "procedural feedback scope index contract or physical key mismatch".to_string(),
                ));
            }
            Ok(())
        }
        StoreJsonDecoderKind::ProceduralFeedbackApplicationLedger => {
            let ledger = decode_json::<ProceduralFeedbackApplicationLedgerV3>(value, invalid)?;
            if ledger.job_id != key || ledger.validate().is_err() {
                return Err(invalid(
                    "procedural feedback application ledger contract or physical key mismatch"
                        .to_string(),
                ));
            }
            Ok(())
        }
        StoreJsonDecoderKind::GovernedEvidenceSourceRef => {
            let source_ref = decode_json::<GovernedEvidenceSourceRef>(value, invalid)?;
            if source_ref.schema_version != GOVERNED_EVIDENCE_SOURCE_REF_SCHEMA_VERSION
                || source_ref.physical_key != key
                || !source_ref.owner_ref.is_valid()
                || source_ref.owner_incarnation == 0
                || source_ref.owner_revision == 0
                || source_ref.source_revision == 0
                || !canonical_nonempty(&source_ref.memory_space_id)
                || !canonical_nonempty(&source_ref.mounted_subject_id)
                || !canonical_nonempty(&source_ref.source_locator_digest)
                || !canonical_nonempty(&source_ref.canonical_evidence_group)
                || !canonical_nonempty(&source_ref.content_digest)
            {
                return Err(invalid(
                    "governed evidence source ref structure or physical key mismatch".to_string(),
                ));
            }
            Ok(())
        }
        StoreJsonDecoderKind::GovernedEvidenceSourceClaimManifest => {
            let manifest = decode_json::<GovernedEvidenceSourceClaimManifest>(value, invalid)?;
            super::validate_evidence_claim_manifest_structure(&manifest, key)
                .map_err(|error| invalid(error.to_string()))
        }
        _ => unreachable!("non-thick decoder routed to thick_plane_decoders"),
    }
}

fn validate_memory_graph_membership<T: DeserializeOwned>(
    value: &serde_json::Value,
    key: &str,
    physical_key_field: &str,
    fields: &[&str],
    invalid: impl Fn(String) -> Error + Copy,
) -> Result<()> {
    require_exact_object_fields(value, fields, invalid)?;
    let _: T = decode_json(value, invalid)?;
    let string = |field: &str| {
        value
            .get(field)
            .and_then(serde_json::Value::as_str)
            .filter(|value| canonical_nonempty(value))
    };
    let revision = value
        .get("manifest_generation")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or_default();
    let schema_version = value
        .get("schema_version")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or_default();
    let memory_space_id = string("memory_space_id");
    let mounted_subject_id = string("mounted_subject_id");
    if schema_version != u64::from(MEMORY_GRAPH_SCHEMA_VERSION)
        || revision == 0
        || string(physical_key_field) != Some(key)
        || string("graph_revision").is_none()
        || string("document_key").is_none()
        || string("dependency_digest").is_none()
        || memory_space_id
            .zip(mounted_subject_id)
            .is_none_or(|(space, subject)| {
                string("scope_digest") != Some(memory_graph_scope_digest(space, subject).as_str())
            })
    {
        return Err(invalid(
            "memory graph membership structure or physical key mismatch".to_string(),
        ));
    }
    Ok(())
}
