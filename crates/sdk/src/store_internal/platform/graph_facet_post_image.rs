#![allow(unused_imports)]
use super::*;
use bm_core::compact_runtime::{CompactBTreeExt, CompactSortExt};

pub(super) fn is_graph_namespace(namespace: &str) -> bool {
    matches!(
        namespace,
        MEMORY_GRAPH_MANIFEST_NAMESPACE
            | MEMORY_GRAPH_REVISION_NAMESPACE
            | MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE
            | MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE
            | MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE
            | MEMORY_GRAPH_INDEX_NAMESPACE
            | MEMORY_GRAPH_NODE_NAMESPACE
            | MEMORY_GRAPH_EDGE_NAMESPACE
            | MEMORY_GRAPH_BACKLINK_NAMESPACE
    )
}

pub(super) fn graph_effect_event_scope(
    batch_scope: &StoreEventScope,
    namespace: &str,
    key: &str,
    graph_scopes: &[(String, String, String)],
) -> StoreEventScope {
    if !is_graph_namespace(namespace) {
        return batch_scope.clone();
    }
    graph_scopes
        .iter()
        .find(|(_, _, scope_digest)| key.starts_with(&format!("scope:{scope_digest}:doc:")))
        .map(|(_, mounted_subject_id, _)| {
            batch_scope.clone().with_subject(mounted_subject_id.clone())
        })
        .unwrap_or_else(|| batch_scope.clone())
}

fn batch_graph_scope_json_keys(
    batch: &StoreMutationBatch,
    namespace: &str,
    scope_digest: &str,
) -> BTreeSet<String> {
    let prefix = format!("scope:{scope_digest}:doc:");
    batch_json_keys(batch, namespace)
        .into_iter()
        .filter(|key| key.starts_with(&prefix))
        .collect()
}

fn scoped_graph_state_keys(
    state: &BackendTransactionState,
    namespace: &str,
    scope_digest: &str,
) -> BTreeSet<String> {
    let prefix = format!("scope:{scope_digest}:doc:");
    state
        .json
        .keys()
        .filter(|(candidate_namespace, key)| {
            candidate_namespace == namespace && key.starts_with(&prefix)
        })
        .map(|(_, key)| key.clone())
        .collect()
}

pub(super) fn validate_facet_post_image(
    batch: &StoreMutationBatch,
    before: &BackendTransactionState,
    after: &BackendTransactionState,
) -> Result<()> {
    let source_withdrawal = batch_withdraws_transcript_sources(batch);
    let facet_touched = source_withdrawal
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
    let long_term_facet_transaction = source_withdrawal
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
                        bm_core::compact_runtime::json::from_value::<MemoryFacetIndexDoc>(
                            value.clone(),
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
                    bm_core::compact_runtime::json::from_value::<MemoryFacetIndexManifest>(
                        value.clone(),
                    )
                    .is_ok_and(|manifest| manifest.subject_id == memory_space_id)
                        || bm_core::compact_runtime::json::from_value::<MemoryFacetPostingDoc>(
                            value.clone(),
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
    let mut facet_owners = Vec::new();
    for key in facet_keys {
        let image = governed_image::<MemoryFacetIndexDoc>(
            MEMORY_FACET_INDEX_NAMESPACE,
            &key,
            before,
            after,
        )?;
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

    for mutation in &batch.mutations {
        match mutation {
            StoreMutation::PutJson {
                namespace, value, ..
            } if namespace
                == crate::store_internal::schema::LONG_TERM_VERSION_MATERIAL_NAMESPACE =>
            {
                let material = bm_core::compact_runtime::json::from_value::<
                    LongTermMemoryVersionMaterial,
                >(value.clone())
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
                let head =
                    bm_core::compact_runtime::json::from_value::<LongTermMemoryHeadManifest>(
                        value.clone(),
                    )
                    .map_err(|error| {
                        Error::config(
                            "memory_write_transaction_post_image_decode_failed",
                            error.to_string(),
                        )
                    })?;
                owner_refs.insert(head.owner_ref);
            }
            StoreMutation::PutJson {
                namespace,
                value,
                record_key,
                ..
            } if namespace == GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE => {
                let owner = bm_core::compact_runtime::json::from_value::<GovernedEvidenceDocument>(
                    value.clone(),
                )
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
                owner_refs.insert(GovernedMemoryOwnerRef::new(
                    GovernedMemoryOwnerPlane::EvidenceDocument,
                    record_key.clone(),
                ));
            }
            StoreMutation::DeleteJson {
                namespace,
                record_key,
                ..
            } if namespace == GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE => {
                owner_refs.insert(GovernedMemoryOwnerRef::new(
                    GovernedMemoryOwnerPlane::EvidenceDocument,
                    record_key.clone(),
                ));
            }
            _ => {}
        }
    }
    let mut long_term_owners = Vec::new();
    let mut evidence_document_owners = Vec::new();
    for owner_ref in owner_refs {
        match owner_ref.owner_plane {
            GovernedMemoryOwnerPlane::LongTerm => {
                long_term_owners.push(governed_long_term_material_image(
                    memory_space_id,
                    memory_space_id,
                    &owner_ref,
                    before,
                    after,
                )?);
            }
            GovernedMemoryOwnerPlane::EvidenceDocument => {
                let key =
                    scoped_governed_evidence_document_key(memory_space_id, &owner_ref.owner_id)?;
                evidence_document_owners.push(governed_image::<GovernedEvidenceDocument>(
                    GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE,
                    &key,
                    before,
                    after,
                )?);
            }
            _ => {
                return Err(Error::config(
                    "memory_write_transaction_owner_facet_post_image_invalid",
                    format!(
                        "unsupported governed facet owner plane {}",
                        owner_ref.owner_plane.as_str()
                    ),
                ));
            }
        }
    }

    for image in &long_term_owners {
        let Some(material) = image.after.as_ref() else {
            continue;
        };
        if let Some(facet) = facet_owners
            .iter()
            .filter_map(|image| image.after.as_ref())
            .find(|facet| facet.owner_ref == material.owner_ref)
        {
            let projected = project_long_term_evidence_from_image(after, material)?;
            let expected = build_long_term_memory_facet_index_doc(
                &projected,
                memory_space_id.to_string(),
                facet.subject_ids.clone(),
                facet.facet_index_revision,
            )
            .map_err(|error| Error::config("long_term_source_facet", error.to_string()))?;
            if facet != &expected {
                return Err(Error::config(
                    "long_term_source_facet",
                    "facet differs from available owner evidence",
                ));
            }
        }
    }

    ensure_post_image_validation(
        "memory_write_transaction_owner_facet_post_image_invalid",
        validate_memory_facet_post_image(&MemoryFacetPostImageClosure {
            memory_space_id: memory_space_id.to_string(),
            long_term_owner_id: memory_space_id.to_string(),
            mounted_subject_id: subject_id.to_string(),
            long_term_owners,
            evidence_document_owners,
            facet_owners,
            postings,
            manifest,
        }),
    )
}

#[derive(Default)]
struct GraphDependencyKeys {
    revisions: BTreeSet<String>,
    node_memberships: BTreeSet<String>,
    edge_memberships: BTreeSet<String>,
    backlink_memberships: BTreeSet<String>,
    indexes: BTreeSet<String>,
}

fn graph_dependency_keys(manifests: &[&Option<MemoryGraphScopeManifest>]) -> GraphDependencyKeys {
    let mut keys = GraphDependencyKeys::default();
    for manifest in manifests.iter().filter_map(|manifest| (*manifest).as_ref()) {
        keys.revisions.insert(manifest.revision.storage_key.clone());
        keys.node_memberships.extend(
            manifest
                .node_memberships
                .iter()
                .map(|item| item.storage_key.clone()),
        );
        keys.edge_memberships.extend(
            manifest
                .edge_memberships
                .iter()
                .map(|item| item.storage_key.clone()),
        );
        keys.backlink_memberships.extend(
            manifest
                .backlink_memberships
                .iter()
                .map(|item| item.storage_key.clone()),
        );
        keys.indexes.extend(
            manifest
                .recall_indexes
                .iter()
                .map(|item| item.storage_key.clone()),
        );
    }
    keys
}

pub(super) fn validate_graph_post_image(
    batch: &StoreMutationBatch,
    before: &BackendTransactionState,
    after: &BackendTransactionState,
    graph_repair_authorized: bool,
) -> Result<()> {
    let graph_namespaces = [
        MEMORY_GRAPH_MANIFEST_NAMESPACE,
        MEMORY_GRAPH_REVISION_NAMESPACE,
        MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE,
        MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE,
        MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE,
        MEMORY_GRAPH_INDEX_NAMESPACE,
        MEMORY_GRAPH_NODE_NAMESPACE,
        MEMORY_GRAPH_EDGE_NAMESPACE,
        MEMORY_GRAPH_BACKLINK_NAMESPACE,
    ];
    let graph_touched = graph_namespaces
        .iter()
        .any(|namespace| batch_mutates_namespace(batch, namespace));
    let evidence_owner_touched =
        batch_mutates_namespace(batch, GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE);
    let source_withdrawal = batch_withdraws_transcript_sources(batch);
    if !graph_touched && !evidence_owner_touched && !source_withdrawal {
        return Ok(());
    }
    let mut manifest_keys = batch_json_keys(batch, MEMORY_GRAPH_MANIFEST_NAMESPACE);
    if source_withdrawal {
        for ((namespace, key), value) in &after.json {
            if namespace == MEMORY_GRAPH_MANIFEST_NAMESPACE
                && bm_core::compact_runtime::json::from_value::<MemoryGraphScopeManifest>(
                    value.clone(),
                )
                .is_ok_and(|manifest| manifest.memory_space_id == batch.scope.memory_space_id)
            {
                manifest_keys.insert(key.clone());
            }
        }
    }
    if manifest_keys.is_empty() && !source_withdrawal {
        return Err(Error::config(
            "memory_write_transaction_graph_post_image_invalid",
            "governed graph effects require a typed graph manifest mutation",
        ));
    }
    let mut scopes = BTreeSet::new();
    for manifest_key in manifest_keys {
        let manifest = governed_image::<MemoryGraphScopeManifest>(
            MEMORY_GRAPH_MANIFEST_NAMESPACE,
            &manifest_key,
            before,
            after,
        )?;
        let Some(scope_manifest) = manifest.after.as_ref().or(manifest.before.as_ref()) else {
            return Err(Error::config(
                "memory_write_transaction_graph_post_image_invalid",
                "graph manifest mutation has no typed before or after image",
            ));
        };
        if scope_manifest.memory_space_id != batch.scope.memory_space_id
            || manifest_key
                != memory_graph_scope_manifest_key(
                    &scope_manifest.memory_space_id,
                    &scope_manifest.mounted_subject_id,
                )
        {
            return Err(Error::config(
                "memory_write_transaction_graph_post_image_invalid",
                "graph manifest scope is non-canonical or crosses MemorySpace ownership",
            ));
        }
        scopes.insert((
            scope_manifest.memory_space_id.clone(),
            scope_manifest.mounted_subject_id.clone(),
        ));
    }
    for (memory_space_id, subject_id) in scopes {
        validate_graph_scope_post_image(
            batch,
            before,
            after,
            graph_repair_authorized,
            &memory_space_id,
            &subject_id,
        )?;
    }
    Ok(())
}

fn validate_graph_scope_post_image(
    batch: &StoreMutationBatch,
    before: &BackendTransactionState,
    after: &BackendTransactionState,
    graph_repair_authorized: bool,
    memory_space_id: &str,
    subject_id: &str,
) -> Result<()> {
    let graph_namespaces = [
        MEMORY_GRAPH_MANIFEST_NAMESPACE,
        MEMORY_GRAPH_REVISION_NAMESPACE,
        MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE,
        MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE,
        MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE,
        MEMORY_GRAPH_INDEX_NAMESPACE,
        MEMORY_GRAPH_NODE_NAMESPACE,
        MEMORY_GRAPH_EDGE_NAMESPACE,
        MEMORY_GRAPH_BACKLINK_NAMESPACE,
    ];
    let scope_digest = memory_graph_scope_digest(memory_space_id, subject_id);
    let graph_touched = graph_namespaces
        .iter()
        .any(|namespace| !batch_graph_scope_json_keys(batch, namespace, &scope_digest).is_empty());
    let evidence_owner_touched =
        batch_mutates_namespace(batch, GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE);
    let manifest_key = memory_graph_scope_manifest_key(memory_space_id, subject_id);
    let manifest = governed_image::<MemoryGraphScopeManifest>(
        MEMORY_GRAPH_MANIFEST_NAMESPACE,
        &manifest_key,
        before,
        after,
    )?;
    let scoped_after_manifest_keys =
        scoped_graph_state_keys(after, MEMORY_GRAPH_MANIFEST_NAMESPACE, &scope_digest);
    let expected_after_manifest_keys = manifest
        .after
        .as_ref()
        .map(|_| BTreeSet::from([manifest_key.clone()]))
        .unwrap_or_default();
    if scoped_after_manifest_keys != expected_after_manifest_keys {
        return Err(Error::config(
            "memory_write_transaction_graph_post_image_invalid",
            "graph after-state manifest keys must exactly match the transaction scope closure",
        ));
    }
    let GraphDependencyKeys {
        revisions: expected_after_revision_keys,
        node_memberships: expected_after_node_membership_keys,
        edge_memberships: expected_after_edge_membership_keys,
        backlink_memberships: expected_after_backlink_membership_keys,
        indexes: expected_after_index_keys,
    } = graph_dependency_keys(&[&manifest.after]);
    for (namespace, expected) in [
        (
            MEMORY_GRAPH_REVISION_NAMESPACE,
            expected_after_revision_keys,
        ),
        (
            MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE,
            expected_after_node_membership_keys,
        ),
        (
            MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE,
            expected_after_edge_membership_keys,
        ),
        (
            MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE,
            expected_after_backlink_membership_keys,
        ),
        (MEMORY_GRAPH_INDEX_NAMESPACE, expected_after_index_keys),
    ] {
        if scoped_graph_state_keys(after, namespace, &scope_digest) != expected {
            return Err(Error::config(
                "memory_write_transaction_graph_post_image_invalid",
                format!("graph after-state {namespace} keys do not exactly match the manifest"),
            ));
        }
    }
    let scoped_graph_after_present = graph_namespaces
        .iter()
        .any(|namespace| !scoped_graph_state_keys(after, namespace, &scope_digest).is_empty());
    if !graph_touched
        && !evidence_owner_touched
        && manifest.before.is_none()
        && manifest.after.is_none()
        && !scoped_graph_after_present
    {
        return Ok(());
    }
    if graph_touched
        && batch_graph_scope_json_keys(batch, MEMORY_GRAPH_MANIFEST_NAMESPACE, &scope_digest)
            != BTreeSet::from([manifest_key.clone()])
    {
        return Err(Error::config(
            "memory_write_transaction_graph_post_image_invalid",
            "graph manifest mutations must exactly match the transaction scope manifest",
        ));
    }

    let GraphDependencyKeys {
        revisions: mut revision_keys,
        node_memberships: mut node_membership_keys,
        edge_memberships: mut edge_membership_keys,
        backlink_memberships: mut backlink_membership_keys,
        indexes: mut index_keys,
    } = graph_dependency_keys(&[&manifest.before, &manifest.after]);
    revision_keys.extend(scoped_graph_state_keys(
        after,
        MEMORY_GRAPH_REVISION_NAMESPACE,
        &scope_digest,
    ));
    node_membership_keys.extend(scoped_graph_state_keys(
        after,
        MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE,
        &scope_digest,
    ));
    edge_membership_keys.extend(scoped_graph_state_keys(
        after,
        MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE,
        &scope_digest,
    ));
    backlink_membership_keys.extend(scoped_graph_state_keys(
        after,
        MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE,
        &scope_digest,
    ));
    index_keys.extend(scoped_graph_state_keys(
        after,
        MEMORY_GRAPH_INDEX_NAMESPACE,
        &scope_digest,
    ));
    if graph_touched
        && batch_graph_scope_json_keys(batch, MEMORY_GRAPH_REVISION_NAMESPACE, &scope_digest)
            != revision_keys
    {
        return Err(Error::config(
            "memory_write_transaction_graph_post_image_invalid",
            "graph revision mutations must exactly match the scope manifest closure",
        ));
    }
    node_membership_keys.extend(batch_graph_scope_json_keys(
        batch,
        MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE,
        &scope_digest,
    ));
    edge_membership_keys.extend(batch_graph_scope_json_keys(
        batch,
        MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE,
        &scope_digest,
    ));
    backlink_membership_keys.extend(batch_graph_scope_json_keys(
        batch,
        MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE,
        &scope_digest,
    ));
    index_keys.extend(batch_graph_scope_json_keys(
        batch,
        MEMORY_GRAPH_INDEX_NAMESPACE,
        &scope_digest,
    ));

    if revision_keys.len() != 1 {
        return Err(Error::config(
            "memory_write_transaction_graph_post_image_invalid",
            "graph closure must resolve to exactly one revision key",
        ));
    }
    let revision_key = revision_keys
        .into_iter()
        .next()
        .expect("revision key cardinality checked");
    let revision = governed_image::<MemoryGraphRevisionDoc>(
        MEMORY_GRAPH_REVISION_NAMESPACE,
        &revision_key,
        before,
        after,
    )?;
    let node_memberships = node_membership_keys
        .into_iter()
        .map(|key| {
            governed_image::<MemoryGraphNodeMembership>(
                MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE,
                &key,
                before,
                after,
            )
        })
        .collect::<Result<Vec<_>>>()?;
    let edge_memberships = edge_membership_keys
        .into_iter()
        .map(|key| {
            governed_image::<MemoryGraphEdgeMembership>(
                MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE,
                &key,
                before,
                after,
            )
        })
        .collect::<Result<Vec<_>>>()?;
    let backlink_memberships = backlink_membership_keys
        .into_iter()
        .map(|key| {
            governed_image::<MemoryGraphBacklinkMembership>(
                MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE,
                &key,
                before,
                after,
            )
        })
        .collect::<Result<Vec<_>>>()?;
    let indexes = index_keys
        .into_iter()
        .map(|key| {
            governed_image::<MemoryGraphRecallIndexDoc>(
                MEMORY_GRAPH_INDEX_NAMESPACE,
                &key,
                before,
                after,
            )
        })
        .collect::<Result<Vec<_>>>()?;

    let expected_after_node_keys = node_memberships
        .iter()
        .filter_map(|image| image.after.as_ref().map(|value| value.document_key.clone()))
        .collect_btree_set();
    let expected_after_edge_keys = edge_memberships
        .iter()
        .filter_map(|image| image.after.as_ref().map(|value| value.document_key.clone()))
        .collect_btree_set();
    let expected_after_backlink_keys = backlink_memberships
        .iter()
        .filter_map(|image| image.after.as_ref().map(|value| value.document_key.clone()))
        .collect_btree_set();
    for (namespace, expected) in [
        (MEMORY_GRAPH_NODE_NAMESPACE, expected_after_node_keys),
        (MEMORY_GRAPH_EDGE_NAMESPACE, expected_after_edge_keys),
        (
            MEMORY_GRAPH_BACKLINK_NAMESPACE,
            expected_after_backlink_keys,
        ),
    ] {
        if scoped_graph_state_keys(after, namespace, &scope_digest) != expected {
            return Err(Error::config(
                "memory_write_transaction_graph_post_image_invalid",
                format!("graph after-state {namespace} keys do not exactly match memberships"),
            ));
        }
    }

    let mut owner_refs = BTreeSet::new();
    for namespace in [
        crate::store_internal::schema::LONG_TERM_VERSION_MATERIAL_NAMESPACE,
        crate::store_internal::schema::LONG_TERM_HEAD_MANIFEST_NAMESPACE,
    ] {
        for key in batch_json_keys(batch, namespace) {
            let owner_ref = match namespace {
                crate::store_internal::schema::LONG_TERM_VERSION_MATERIAL_NAMESPACE => {
                    let image = governed_image::<LongTermMemoryVersionMaterial>(
                        namespace, &key, before, after,
                    )?;
                    image
                        .after
                        .as_ref()
                        .or(image.before.as_ref())
                        .map(|material| material.owner_ref.clone())
                }
                crate::store_internal::schema::LONG_TERM_HEAD_MANIFEST_NAMESPACE => {
                    let image = governed_image::<LongTermMemoryHeadManifest>(
                        namespace, &key, before, after,
                    )?;
                    image
                        .after
                        .as_ref()
                        .or(image.before.as_ref())
                        .map(|head| head.owner_ref.clone())
                }
                _ => None,
            };
            if let Some(owner_ref) = owner_ref {
                owner_refs.insert(owner_ref);
            }
        }
    }
    for key in batch_json_keys(batch, GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE) {
        let image = governed_image::<GovernedEvidenceDocument>(
            GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE,
            &key,
            before,
            after,
        )?;
        if let Some(owner) = image.after.as_ref().or(image.before.as_ref()) {
            owner_refs.insert(GovernedMemoryOwnerRef::new(
                GovernedMemoryOwnerPlane::EvidenceDocument,
                owner.document_id.clone(),
            ));
        }
    }
    let mut node_keys =
        batch_graph_scope_json_keys(batch, MEMORY_GRAPH_NODE_NAMESPACE, &scope_digest);
    node_keys.extend(scoped_graph_state_keys(
        after,
        MEMORY_GRAPH_NODE_NAMESPACE,
        &scope_digest,
    ));
    for membership in &node_memberships {
        for value in membership.before.iter().chain(membership.after.iter()) {
            owner_refs.insert(value.owner_ref.clone());
        }
        if let Some(value) = membership.after.as_ref().or(membership.before.as_ref()) {
            node_keys.insert(value.document_key.clone());
        }
    }
    let mut edge_keys =
        batch_graph_scope_json_keys(batch, MEMORY_GRAPH_EDGE_NAMESPACE, &scope_digest);
    edge_keys.extend(scoped_graph_state_keys(
        after,
        MEMORY_GRAPH_EDGE_NAMESPACE,
        &scope_digest,
    ));
    for membership in &edge_memberships {
        if let Some(value) = membership.after.as_ref().or(membership.before.as_ref()) {
            edge_keys.insert(value.document_key.clone());
        }
    }
    let mut backlink_keys =
        batch_graph_scope_json_keys(batch, MEMORY_GRAPH_BACKLINK_NAMESPACE, &scope_digest);
    backlink_keys.extend(scoped_graph_state_keys(
        after,
        MEMORY_GRAPH_BACKLINK_NAMESPACE,
        &scope_digest,
    ));
    for membership in &backlink_memberships {
        if let Some(value) = membership.after.as_ref().or(membership.before.as_ref()) {
            backlink_keys.insert(value.document_key.clone());
        }
    }
    let nodes = node_keys
        .into_iter()
        .map(|key| {
            governed_image::<MemoryGraphNode>(MEMORY_GRAPH_NODE_NAMESPACE, &key, before, after)
        })
        .collect::<Result<Vec<_>>>()?;
    let edges = edge_keys
        .into_iter()
        .map(|key| {
            governed_image::<MemoryGraphEdge>(MEMORY_GRAPH_EDGE_NAMESPACE, &key, before, after)
        })
        .collect::<Result<Vec<_>>>()?;
    let backlinks = backlink_keys
        .into_iter()
        .map(|key| {
            governed_image::<EvidenceBacklink>(MEMORY_GRAPH_BACKLINK_NAMESPACE, &key, before, after)
        })
        .collect::<Result<Vec<_>>>()?;
    let mut long_term_owners = Vec::new();
    let mut evidence_document_owners = Vec::new();
    for owner_ref in owner_refs {
        match owner_ref.owner_plane {
            GovernedMemoryOwnerPlane::LongTerm => {
                long_term_owners.push(governed_long_term_material_image(
                    memory_space_id,
                    memory_space_id,
                    &owner_ref,
                    before,
                    after,
                )?);
            }
            GovernedMemoryOwnerPlane::EvidenceDocument => {
                let key =
                    scoped_governed_evidence_document_key(memory_space_id, &owner_ref.owner_id)?;
                evidence_document_owners.push(governed_image::<GovernedEvidenceDocument>(
                    GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE,
                    &key,
                    before,
                    after,
                )?);
            }
            _ => {
                return Err(Error::config(
                    "memory_write_transaction_graph_post_image_invalid",
                    format!(
                        "unsupported governed graph owner plane {}",
                        owner_ref.owner_plane.as_str()
                    ),
                ));
            }
        }
    }

    let mut source_availability_by_owner = BTreeMap::new();
    for image in &long_term_owners {
        if let Some(material) = &image.after {
            let projected = project_long_term_evidence_from_image(after, material)?;
            source_availability_by_owner.insert(
                material.owner_ref.clone(),
                material
                    .governed_content
                    .transcript_sources
                    .iter()
                    .map(|source| {
                        (
                            source.display_citation(),
                            projected.transcript_sources.contains(source),
                        )
                    })
                    .collect_btree_map(),
            );
        }
    }
    let sources_by_node = node_memberships
        .iter()
        .filter_map(|image| image.after.as_ref())
        .filter_map(|member| {
            source_availability_by_owner
                .get(&member.owner_ref)
                .map(|sources| (&member.node_id, sources))
        })
        .collect_btree_map();
    for node in nodes.iter().filter_map(|image| image.after.as_ref()) {
        if let Some(sources) = sources_by_node.get(&node.node_id) {
            if node.evidence_refs.iter().any(|reference| {
                reference.starts_with("transcript:") && sources.get(reference) != Some(&true)
            }) {
                return Err(Error::config(
                    "long_term_source_graph",
                    "node evidence has no available exact owner source",
                ));
            }
        }
    }
    for edge in edges.iter().filter_map(|image| image.after.as_ref()) {
        for reference in edge
            .evidence_refs
            .iter()
            .filter(|reference| reference.starts_with("transcript:"))
        {
            let sources = [&edge.from_node_id, &edge.to_node_id]
                .iter()
                .filter_map(|id| sources_by_node.get(*id))
                .filter_map(|sources| sources.get(reference))
                .copied()
                .collect::<Vec<_>>();
            if sources.contains(&false) || (!sources_by_node.is_empty() && sources.is_empty()) {
                return Err(Error::config(
                    "long_term_source_graph",
                    "edge evidence has no available exact owner source",
                ));
            }
        }
    }

    let referenced = nodes
        .iter()
        .filter_map(|image| image.after.as_ref())
        .flat_map(|node| node.evidence_refs.iter())
        .chain(
            edges
                .iter()
                .filter_map(|image| image.after.as_ref())
                .flat_map(|edge| edge.evidence_refs.iter()),
        )
        .collect_btree_set();
    if backlinks
        .iter()
        .filter_map(|image| image.after.as_ref())
        .any(|backlink| {
            backlink.source_id.starts_with("transcript:")
                && !referenced.contains(&backlink.source_id)
        })
    {
        return Err(Error::config(
            "long_term_source_graph",
            "orphan transcript backlink has no governed consumer",
        ));
    }

    ensure_post_image_validation(
        "memory_write_transaction_graph_post_image_invalid",
        validate_memory_graph_post_image(&MemoryGraphPostImageClosure {
            memory_space_id: memory_space_id.to_string(),
            long_term_owner_id: memory_space_id.to_string(),
            mounted_subject_id: subject_id.to_string(),
            allow_missing_before_owners: graph_repair_authorized,
            validate_transition_successors: true,
            long_term_owners,
            evidence_document_owners,
            manifest,
            revision,
            node_memberships,
            edge_memberships,
            backlink_memberships,
            indexes,
            nodes,
            edges,
            backlinks,
        }),
    )
}

pub(super) fn graph_transaction_scopes(
    batch: &StoreMutationBatch,
    preconditions: &[StoreJsonPrecondition],
) -> Result<Vec<(String, String, String)>> {
    let mut manifests = Vec::new();
    for mutation in &batch.mutations {
        match mutation {
            StoreMutation::PutJson {
                namespace,
                key,
                value,
                ..
            } if namespace == MEMORY_GRAPH_MANIFEST_NAMESPACE => {
                manifests.push((key.clone(), value.clone()));
            }
            StoreMutation::DeleteJson { namespace, key, .. }
                if namespace == MEMORY_GRAPH_MANIFEST_NAMESPACE =>
            {
                let value = preconditions
                    .iter()
                    .find_map(|precondition| match precondition {
                        StoreJsonPrecondition::Exact {
                            namespace,
                            key: precondition_key,
                            value,
                        } if namespace == MEMORY_GRAPH_MANIFEST_NAMESPACE
                            && precondition_key == key =>
                        {
                            Some(value.clone())
                        }
                        _ => None,
                    })
                    .ok_or_else(|| {
                        Error::config(
                            "memory_write_transaction_graph_manifest_closure_missing",
                            "graph manifest deletion requires its exact typed precondition",
                        )
                    })?;
                manifests.push((key.clone(), value));
            }
            _ => {}
        }
    }

    let mut scopes = BTreeMap::new();
    for (key, value) in manifests {
        let manifest = bm_core::compact_runtime::json::from_value::<MemoryGraphScopeManifest>(
            value,
        )
        .map_err(|error| {
            Error::config(
                "memory_write_transaction_graph_manifest_closure_missing",
                format!("invalid typed graph manifest: {error}"),
            )
        })?;
        let memory_space_id = manifest.memory_space_id.trim();
        let mounted_subject_id = manifest.mounted_subject_id.trim();
        let expected_scope_digest = memory_graph_scope_digest(memory_space_id, mounted_subject_id);
        let expected_key = memory_graph_scope_manifest_key(memory_space_id, mounted_subject_id);
        if memory_space_id.is_empty()
            || mounted_subject_id.is_empty()
            || memory_space_id != manifest.memory_space_id
            || mounted_subject_id != manifest.mounted_subject_id
            || memory_space_id != batch.scope.memory_space_id
            || manifest.scope_digest != expected_scope_digest
            || key != expected_key
        {
            return Err(Error::config(
                "memory_write_transaction_graph_scope_mismatch",
                "typed graph manifest is not canonical or belongs to another MemorySpace",
            ));
        }
        let scope = (
            manifest.memory_space_id,
            manifest.mounted_subject_id,
            expected_scope_digest.clone(),
        );
        if scopes
            .insert(expected_scope_digest, scope.clone())
            .is_some_and(|existing| existing != scope)
        {
            return Err(Error::config(
                "memory_write_transaction_graph_scope_mismatch",
                "typed graph scope digest maps to conflicting scope identities",
            ));
        }
    }
    Ok(scopes.into_values().collect())
}

pub(super) fn validate_graph_manifest_closure(
    batch: &StoreMutationBatch,
    preconditions: &[StoreJsonPrecondition],
) -> Result<()> {
    const GRAPH_NAMESPACES: &[&str] = &[
        "memory_graph_nodes",
        "memory_graph_edges",
        "memory_graph_backlinks",
        "memory_graph_indexes",
        "memory_graph_revisions",
        "memory_graph_manifests",
        "memory_graph_node_memberships",
        "memory_graph_edge_memberships",
        "memory_graph_backlink_memberships",
    ];
    let graph_mutations = batch
        .mutations
        .iter()
        .filter_map(|mutation| match mutation {
            StoreMutation::PutJson { namespace, key, .. }
            | StoreMutation::DeleteJson { namespace, key, .. }
                if GRAPH_NAMESPACES.contains(&namespace.as_str()) =>
            {
                Some((namespace.as_str(), key.as_str()))
            }
            _ => None,
        });
    let graph_mutations = graph_mutations.collect::<Vec<_>>();
    let evidence_owner_mutated = batch.mutations.iter().any(|mutation| {
        matches!(
            mutation,
            StoreMutation::PutJson { namespace, .. }
                | StoreMutation::DeleteJson { namespace, .. }
                if namespace == GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE
        )
    });
    if graph_mutations.is_empty() && !evidence_owner_mutated {
        return Ok(());
    }
    if graph_mutations.is_empty() {
        return Err(Error::config(
            "memory_write_transaction_graph_manifest_closure_missing",
            "evidence owner mutations require an explicit same-transaction graph closure",
        ));
    }

    let graph_scopes = graph_transaction_scopes(batch, preconditions)?;
    if graph_scopes.is_empty() {
        return Err(Error::config(
            "memory_write_transaction_graph_manifest_closure_missing",
            "graph mutations require at least one typed graph scope manifest",
        ));
    }
    let expected_prefixes = graph_scopes
        .iter()
        .map(|(_, _, scope_digest)| format!("scope:{scope_digest}:doc:"))
        .collect::<Vec<_>>();
    for (namespace, key) in &graph_mutations {
        let Some(document_digest) = expected_prefixes
            .iter()
            .find_map(|prefix| key.strip_prefix(prefix))
        else {
            return Err(Error::config(
                "memory_write_transaction_graph_scope_mismatch",
                format!("graph mutation {namespace}/{key} is outside every typed graph scope"),
            ));
        };
        let Some(document_digest) = document_digest.strip_prefix("sha256:") else {
            return Err(Error::config(
                "memory_write_transaction_graph_physical_key_invalid",
                format!("graph mutation {namespace}/{key} has an invalid physical key"),
            ));
        };
        if document_digest.len() != 64
            || !document_digest
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(Error::config(
                "memory_write_transaction_graph_physical_key_invalid",
                format!("graph mutation {namespace}/{key} has an invalid physical key"),
            ));
        }
    }

    let expected_manifest_keys = graph_scopes
        .iter()
        .map(|(memory_space_id, mounted_subject_id, _)| {
            memory_graph_scope_manifest_key(memory_space_id, mounted_subject_id)
        })
        .collect_btree_set();
    let manifest_keys = graph_mutations
        .iter()
        .filter_map(|(namespace, key)| {
            (*namespace == MEMORY_GRAPH_MANIFEST_NAMESPACE).then_some(*key)
        })
        .collect_btree_set();
    if manifest_keys == expected_manifest_keys.iter().map(String::as_str).collect() {
        Ok(())
    } else {
        Err(Error::config(
            "memory_write_transaction_graph_manifest_closure_missing",
            "graph mutations require exactly one manifest mutation for every typed graph scope",
        ))
    }
}

pub(super) fn validate_governed_owner_facet_closure(
    batch: &StoreMutationBatch,
    preconditions: &[StoreJsonPrecondition],
) -> Result<()> {
    let mut owner_refs = BTreeSet::new();
    for mutation in &batch.mutations {
        match mutation {
            StoreMutation::PutJson {
                namespace, value, ..
            } if namespace
                == crate::store_internal::schema::LONG_TERM_VERSION_MATERIAL_NAMESPACE =>
            {
                let material = bm_core::compact_runtime::json::from_value::<
                    LongTermMemoryVersionMaterial,
                >(value.clone())
                .map_err(|error| {
                    Error::config(
                        "memory_write_transaction_owner_facet_closure_invalid",
                        format!("invalid long-term material: {error}"),
                    )
                })?;
                owner_refs.insert(material.owner_ref);
            }
            StoreMutation::PutJson {
                namespace, value, ..
            } if namespace == crate::store_internal::schema::LONG_TERM_HEAD_MANIFEST_NAMESPACE => {
                let head =
                    bm_core::compact_runtime::json::from_value::<LongTermMemoryHeadManifest>(
                        value.clone(),
                    )
                    .map_err(|error| {
                        Error::config(
                            "memory_write_transaction_owner_facet_closure_invalid",
                            format!("invalid long-term head: {error}"),
                        )
                    })?;
                owner_refs.insert(head.owner_ref);
            }
            StoreMutation::DeleteJson { namespace, key, .. }
                if namespace
                    == crate::store_internal::schema::LONG_TERM_HEAD_MANIFEST_NAMESPACE =>
            {
                let value = preconditions
                    .iter()
                    .find_map(|precondition| match precondition {
                        StoreJsonPrecondition::Exact {
                            namespace: expected_namespace,
                            key: expected_key,
                            value,
                        } if expected_namespace == namespace && expected_key == key => Some(value),
                        _ => None,
                    })
                    .ok_or_else(|| {
                        Error::config(
                            "memory_write_transaction_owner_facet_closure_invalid",
                            "long-term head delete requires an exact typed precondition",
                        )
                    })?;
                let head =
                    bm_core::compact_runtime::json::from_value::<LongTermMemoryHeadManifest>(
                        value.clone(),
                    )
                    .map_err(|error| {
                        Error::config(
                            "memory_write_transaction_owner_facet_closure_invalid",
                            format!("invalid prior long-term head: {error}"),
                        )
                    })?;
                owner_refs.insert(head.owner_ref);
            }
            StoreMutation::PutJson {
                namespace,
                record_key,
                ..
            }
            | StoreMutation::DeleteJson {
                namespace,
                record_key,
                ..
            } if namespace == GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE => {
                owner_refs.insert(GovernedMemoryOwnerRef::new(
                    GovernedMemoryOwnerPlane::EvidenceDocument,
                    record_key.clone(),
                ));
            }
            _ => {}
        }
    }
    if owner_refs.is_empty() {
        return Ok(());
    }

    let facet_owner_refs = batch
        .mutations
        .iter()
        .filter_map(|mutation| match mutation {
            StoreMutation::PutJson {
                namespace, value, ..
            } if namespace == MEMORY_FACET_INDEX_NAMESPACE => {
                bm_core::compact_runtime::json::from_value::<MemoryFacetIndexDoc>(value.clone())
                    .ok()
                    .map(|doc| doc.owner_ref)
            }
            StoreMutation::DeleteJson { namespace, key, .. }
                if namespace == MEMORY_FACET_INDEX_NAMESPACE =>
            {
                preconditions
                    .iter()
                    .find_map(|precondition| match precondition {
                        StoreJsonPrecondition::Exact {
                            namespace,
                            key: precondition_key,
                            value,
                        } if namespace == MEMORY_FACET_INDEX_NAMESPACE
                            && precondition_key == key =>
                        {
                            bm_core::compact_runtime::json::from_value::<MemoryFacetIndexDoc>(
                                value.clone(),
                            )
                            .ok()
                            .map(|doc| doc.owner_ref)
                        }
                        _ => None,
                    })
            }
            _ => None,
        })
        .collect_btree_set();
    let missing = owner_refs
        .difference(&facet_owner_refs)
        .cloned()
        .collect::<Vec<_>>();
    if missing.is_empty() {
        return Ok(());
    }
    Err(Error::config(
        "memory_write_transaction_owner_facet_closure_missing",
        format!(
            "governed owner mutations require same-transaction facet owner closure: {}",
            missing
                .iter()
                .map(|owner_ref| format!(
                    "{}:{}",
                    owner_ref.owner_plane.as_str(),
                    owner_ref.owner_id
                ))
                .collect::<Vec<_>>()
                .join(",")
        ),
    ))
}

pub(super) fn validate_complete_snapshot_facet_graph_closure(
    snapshot_json: &BTreeMap<(String, String), serde_json::Value>,
) -> Result<()> {
    const SCOPE_BEARING_NAMESPACES: &[&str] = &[
        crate::store_internal::schema::LONG_TERM_VERSION_MATERIAL_NAMESPACE,
        crate::store_internal::schema::LONG_TERM_HEAD_MANIFEST_NAMESPACE,
        crate::store_internal::schema::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE,
        GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE,
        GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE,
        GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE,
        CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE,
        MEMORY_FACET_INDEX_NAMESPACE,
        MEMORY_FACET_POSTING_NAMESPACE,
        MEMORY_GRAPH_MANIFEST_NAMESPACE,
        MEMORY_GRAPH_REVISION_NAMESPACE,
        MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE,
        MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE,
        MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE,
        MEMORY_GRAPH_INDEX_NAMESPACE,
    ];
    const FACET_INPUT_NAMESPACES: &[&str] = &[
        crate::store_internal::schema::LONG_TERM_VERSION_MATERIAL_NAMESPACE,
        crate::store_internal::schema::LONG_TERM_HEAD_MANIFEST_NAMESPACE,
        GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE,
        MEMORY_FACET_INDEX_NAMESPACE,
        MEMORY_FACET_POSTING_NAMESPACE,
    ];
    const GRAPH_INPUT_NAMESPACES: &[&str] = &[
        crate::store_internal::schema::LONG_TERM_VERSION_MATERIAL_NAMESPACE,
        crate::store_internal::schema::LONG_TERM_HEAD_MANIFEST_NAMESPACE,
        GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE,
        MEMORY_GRAPH_MANIFEST_NAMESPACE,
        MEMORY_GRAPH_REVISION_NAMESPACE,
        MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE,
        MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE,
        MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE,
        MEMORY_GRAPH_INDEX_NAMESPACE,
    ];

    fn exact_graph_document_membership_closure(
        snapshot_json: &BTreeMap<(String, String), serde_json::Value>,
    ) -> Result<()> {
        let actual = |namespace: &str| {
            snapshot_json
                .keys()
                .filter_map(|(candidate_namespace, key)| {
                    (candidate_namespace == namespace).then_some(key.clone())
                })
                .collect_btree_set()
        };
        let expected_nodes = snapshot_json
            .iter()
            .filter(|((namespace, _), _)| namespace == MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE)
            .map(|(_, value)| {
                bm_core::compact_runtime::json::from_value::<MemoryGraphNodeMembership>(
                    value.clone(),
                )
                .map(|membership| membership.document_key)
                .map_err(|error| Error::config("store_snapshot_import", error.to_string()))
            })
            .try_collect_btree_set()?;
        let expected_edges = snapshot_json
            .iter()
            .filter(|((namespace, _), _)| namespace == MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE)
            .map(|(_, value)| {
                bm_core::compact_runtime::json::from_value::<MemoryGraphEdgeMembership>(
                    value.clone(),
                )
                .map(|membership| membership.document_key)
                .map_err(|error| Error::config("store_snapshot_import", error.to_string()))
            })
            .try_collect_btree_set()?;
        let expected_backlinks = snapshot_json
            .iter()
            .filter(|((namespace, _), _)| namespace == MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE)
            .map(|(_, value)| {
                bm_core::compact_runtime::json::from_value::<MemoryGraphBacklinkMembership>(
                    value.clone(),
                )
                .map(|membership| membership.document_key)
                .map_err(|error| Error::config("store_snapshot_import", error.to_string()))
            })
            .try_collect_btree_set()?;
        for (namespace, expected) in [
            (MEMORY_GRAPH_NODE_NAMESPACE, expected_nodes),
            (MEMORY_GRAPH_EDGE_NAMESPACE, expected_edges),
            (MEMORY_GRAPH_BACKLINK_NAMESPACE, expected_backlinks),
        ] {
            if actual(namespace) != expected {
                return Err(Error::config(
                    "store_snapshot_import",
                    format!(
                        "complete snapshot {namespace} documents must exactly equal membership-owned keys"
                    ),
                ));
            }
        }
        Ok(())
    }

    fn scope_subjects(namespace: &str, value: &serde_json::Value) -> Result<Vec<(String, String)>> {
        let memory_space_id = value
            .get("memory_space_id")
            .and_then(serde_json::Value::as_str)
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| {
                Error::config(
                    "store_snapshot_import",
                    format!("{namespace} is missing its exact memory-space scope"),
                )
            })?;
        let mut subjects = Vec::new();
        for field in ["factual_owner_id", "mounted_subject_id", "subject_id"] {
            if let Some(subject_id) = value
                .get(field)
                .and_then(serde_json::Value::as_str)
                .filter(|value| !value.trim().is_empty())
            {
                subjects.push(subject_id.to_string());
            }
        }
        if let Some(values) = value.get("subject_ids") {
            let values = values.as_array().ok_or_else(|| {
                Error::config(
                    "store_snapshot_import",
                    format!("{namespace} subject_ids must be an exact array"),
                )
            })?;
            for subject_id in values {
                let subject_id = subject_id
                    .as_str()
                    .filter(|value| !value.trim().is_empty())
                    .ok_or_else(|| {
                        Error::config(
                            "store_snapshot_import",
                            format!("{namespace} contains an invalid subject scope"),
                        )
                    })?;
                subjects.push(subject_id.to_string());
            }
        }
        subjects.compact_sort();
        subjects.dedup();
        if subjects.is_empty() {
            return Err(Error::config(
                "store_snapshot_import",
                format!("{namespace} is missing its exact owner scope"),
            ));
        }
        Ok(subjects
            .into_iter()
            .map(|subject_id| (memory_space_id.to_string(), subject_id))
            .collect())
    }

    fn matches_scope(
        namespace: &str,
        value: &serde_json::Value,
        memory_space_id: &str,
        mounted_subject_id: &str,
    ) -> Result<bool> {
        if !SCOPE_BEARING_NAMESPACES.contains(&namespace) {
            return Ok(false);
        }
        Ok(scope_subjects(namespace, value)?
            .iter()
            .any(|(space, subject)| space == memory_space_id && subject == mounted_subject_id))
    }

    fn batch_for_scope(
        snapshot_json: &BTreeMap<(String, String), serde_json::Value>,
        namespaces: &[&str],
        memory_space_id: &str,
        mounted_subject_id: &str,
        operation: &str,
    ) -> Result<StoreMutationBatch> {
        let mutations = snapshot_json
            .iter()
            .filter_map(|((namespace, key), value)| {
                if !namespaces.contains(&namespace.as_str()) {
                    return None;
                }
                Some(
                    matches_scope(namespace, value, memory_space_id, mounted_subject_id).map(
                        |matches| {
                            matches.then(|| StoreMutation::PutJson {
                                namespace: namespace.clone(),
                                key: key.clone(),
                                value: value.clone(),
                                event_kind: MemoryStoreEventKind::MemoryMaintenance,
                                plane: namespace.clone(),
                                record_key: if namespace == GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE {
                                    value
                                        .get("document_id")
                                        .and_then(serde_json::Value::as_str)
                                        .unwrap_or(key)
                                        .to_string()
                                } else {
                                    key.clone()
                                },
                            })
                        },
                    ),
                )
            })
            .collect::<Result<Vec<_>>>()?
            .into_iter()
            .flatten()
            .collect();
        Ok(StoreMutationBatch {
            transaction_id: format!("{operation}:{memory_space_id}:{mounted_subject_id}"),
            operation: operation.to_string(),
            scope: StoreEventScope::system(operation)
                .with_memory_space(memory_space_id)
                .with_subject(mounted_subject_id),
            mutations,
        })
    }

    exact_graph_document_membership_closure(snapshot_json)?;

    let mut scopes = BTreeSet::new();
    for ((namespace, _), value) in snapshot_json {
        if SCOPE_BEARING_NAMESPACES.contains(&namespace.as_str()) {
            scopes.extend(scope_subjects(namespace, value)?);
        }
    }
    if scopes.is_empty() {
        return Ok(());
    }

    let state = BackendTransactionState {
        json: snapshot_json.clone(),
        blobs: BTreeMap::new(),
        events: Vec::new(),
    };
    for (memory_space_id, mounted_subject_id) in scopes {
        let facet_batch = batch_for_scope(
            snapshot_json,
            FACET_INPUT_NAMESPACES,
            &memory_space_id,
            &mounted_subject_id,
            "store_snapshot_facet_validation",
        )?;
        if !facet_batch.mutations.is_empty() {
            validate_facet_post_image(&facet_batch, &state, &state)?;
        }

        let graph_batch = batch_for_scope(
            snapshot_json,
            GRAPH_INPUT_NAMESPACES,
            &memory_space_id,
            &mounted_subject_id,
            "store_snapshot_graph_validation",
        )?;
        let graph_closure_present = graph_batch.mutations.iter().any(|mutation| {
            matches!(
                mutation,
                StoreMutation::PutJson { namespace, .. }
                    if namespace.starts_with("memory_graph_")
            )
        });
        if graph_closure_present {
            validate_graph_post_image(&graph_batch, &state, &state, false)?;
        }
    }
    Ok(())
}

pub(super) fn append_thick_long_term_source_dependencies(
    namespace: &str,
    value: &serde_json::Value,
    reads: &mut Vec<(String, String)>,
) -> Result<bool> {
    match namespace {
        MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE => {
            let membership: MemoryGraphNodeMembership =
                decode_transaction_dependency(value, "graph membership")?;
            if membership.owner_ref.owner_plane == GovernedMemoryOwnerPlane::LongTerm {
                reads.push((
                    crate::store_internal::LONG_TERM_HEAD_MANIFEST_NAMESPACE.to_string(),
                    long_term_version_head_key(
                        &membership.memory_space_id,
                        &membership.memory_space_id,
                        &membership.owner_ref,
                    )?,
                ));
            }
            Ok(true)
        }
        MEMORY_FACET_POSTING_NAMESPACE => {
            if let Ok(manifest) = bm_core::compact_runtime::json::from_value::<
                MemoryFacetIndexManifest,
            >(value.clone())
            {
                reads.extend(manifest.posting_revisions.into_iter().map(|posting| {
                    (
                        MEMORY_FACET_POSTING_NAMESPACE.to_string(),
                        posting.posting_key,
                    )
                }));
            }
            Ok(true)
        }
        _ => Ok(false),
    }
}

pub(super) fn append_thick_transaction_dependency_reads(
    batch: &StoreMutationBatch,
    namespace: &str,
    value: &serde_json::Value,
    reads: &mut BTreeSet<(String, String)>,
) -> Result<bool> {
    match namespace {
        GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE => {
            let manifest = decode_transaction_dependency::<GovernedEvidenceSourceClaimManifest>(
                value,
                "evidence source claim manifest",
            )?;
            reads.extend(
                manifest
                    .owner_keys
                    .into_iter()
                    .map(|key| (GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.to_string(), key)),
            );
            reads.extend(
                manifest
                    .claim_keys
                    .into_iter()
                    .map(|key| (GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE.to_string(), key)),
            );
            Ok(true)
        }
        GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE => {
            let owner =
                decode_transaction_dependency::<GovernedEvidenceDocument>(value, "evidence owner")?;
            let claim = governed_evidence_source_ref_from_document(&owner)?;
            reads.insert((
                GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE.to_string(),
                claim.physical_key,
            ));
            Ok(true)
        }
        GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE => {
            let claim = decode_transaction_dependency::<GovernedEvidenceSourceRef>(
                value,
                "evidence source claim",
            )?;
            reads.extend(governed_owner_storage_addresses(
                &batch.scope.memory_space_id,
                &batch.scope.subject_id,
                &claim.owner_ref,
                claim.owner_revision,
            )?);
            Ok(true)
        }
        MEMORY_FACET_POSTING_NAMESPACE => {
            if let Ok(manifest) = bm_core::compact_runtime::json::from_value::<
                MemoryFacetIndexManifest,
            >(value.clone())
            {
                for owner in manifest.owner_versions {
                    reads.insert((
                        MEMORY_FACET_INDEX_NAMESPACE.to_string(),
                        scoped_memory_facet_owner_storage_key(
                            &batch.scope.memory_space_id,
                            &batch.scope.subject_id,
                            &owner.owner_ref,
                        )
                        .map_err(|error| {
                            Error::config(
                                "memory_write_transaction_dependency_read_set",
                                format!("facet owner key: {error:?}"),
                            )
                        })?,
                    ));
                    reads.extend(governed_owner_storage_addresses(
                        &batch.scope.memory_space_id,
                        &batch.scope.subject_id,
                        &owner.owner_ref,
                        owner.owner_revision,
                    )?);
                }
                reads.extend(manifest.posting_revisions.into_iter().map(|posting| {
                    (
                        MEMORY_FACET_POSTING_NAMESPACE.to_string(),
                        posting.posting_key,
                    )
                }));
            }
            Ok(true)
        }
        MEMORY_FACET_INDEX_NAMESPACE => {
            let facet =
                decode_transaction_dependency::<MemoryFacetIndexDoc>(value, "memory facet owner")?;
            reads.extend(governed_owner_storage_addresses(
                &batch.scope.memory_space_id,
                &batch.scope.subject_id,
                &facet.owner_ref,
                facet.owner_revision,
            )?);
            Ok(true)
        }
        _ => append_thick_graph_dependency_reads(namespace, value, reads),
    }
}

fn append_thick_graph_dependency_reads(
    namespace: &str,
    value: &serde_json::Value,
    reads: &mut BTreeSet<(String, String)>,
) -> Result<bool> {
    match namespace {
        MEMORY_GRAPH_MANIFEST_NAMESPACE => {
            let manifest = decode_transaction_dependency::<MemoryGraphScopeManifest>(
                value,
                "memory graph manifest",
            )?;
            reads.insert((
                MEMORY_GRAPH_REVISION_NAMESPACE.to_string(),
                manifest.revision.storage_key,
            ));
            reads.extend(manifest.node_memberships.into_iter().map(|dependency| {
                (
                    MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE.to_string(),
                    dependency.storage_key,
                )
            }));
            reads.extend(manifest.edge_memberships.into_iter().map(|dependency| {
                (
                    MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE.to_string(),
                    dependency.storage_key,
                )
            }));
            reads.extend(manifest.backlink_memberships.into_iter().map(|dependency| {
                (
                    MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE.to_string(),
                    dependency.storage_key,
                )
            }));
            reads.extend(manifest.recall_indexes.into_iter().map(|dependency| {
                (
                    MEMORY_GRAPH_INDEX_NAMESPACE.to_string(),
                    dependency.storage_key,
                )
            }));
            Ok(true)
        }
        MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE => {
            let membership = decode_transaction_dependency::<MemoryGraphNodeMembership>(
                value,
                "memory graph node membership",
            )?;
            reads.insert((
                MEMORY_GRAPH_NODE_NAMESPACE.to_string(),
                membership.document_key,
            ));
            reads.insert((
                MEMORY_GRAPH_INDEX_NAMESPACE.to_string(),
                membership.index_key,
            ));
            reads.extend(
                membership
                    .backlink_membership_keys
                    .into_iter()
                    .map(|key| (MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE.to_string(), key)),
            );
            reads.extend(governed_owner_storage_addresses(
                &membership.memory_space_id,
                &membership.mounted_subject_id,
                &membership.owner_ref,
                membership.owner_revision,
            )?);
            Ok(true)
        }
        MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE => {
            let membership = decode_transaction_dependency::<MemoryGraphEdgeMembership>(
                value,
                "memory graph edge membership",
            )?;
            reads.insert((
                MEMORY_GRAPH_EDGE_NAMESPACE.to_string(),
                membership.document_key,
            ));
            reads.extend(
                membership
                    .backlink_membership_keys
                    .into_iter()
                    .map(|key| (MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE.to_string(), key)),
            );
            Ok(true)
        }
        MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE => {
            let membership = decode_transaction_dependency::<MemoryGraphBacklinkMembership>(
                value,
                "memory graph backlink membership",
            )?;
            reads.insert((
                MEMORY_GRAPH_BACKLINK_NAMESPACE.to_string(),
                membership.document_key,
            ));
            Ok(true)
        }
        _ => Ok(false),
    }
}
