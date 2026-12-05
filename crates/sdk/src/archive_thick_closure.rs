#![allow(unused_imports)]
use super::*;
use bm_core::compact_runtime::{CompactBTreeExt, CompactSortExt};

pub(super) fn rebuild_projected_facet_closure(
    snapshot: &mut StoreSnapshot,
    scope: &MemorySpaceScope,
    retained_owners: &BTreeSet<bm_core::memory::GovernedMemoryOwnerRef>,
) -> Result<()> {
    let facet_scope_id = |owner_plane: bm_core::memory::GovernedMemoryOwnerPlane| match owner_plane
    {
        bm_core::memory::GovernedMemoryOwnerPlane::LongTerm => Ok(scope.memory_space_id.as_str()),
        bm_core::memory::GovernedMemoryOwnerPlane::EvidenceDocument => {
            Ok(scope.mounted_subject_id.as_str())
        }
        _ => Err(Error::config(
            "memory_space_export",
            "projected facet owner uses an unsupported owner plane",
        )),
    };
    let mut owner_versions =
        BTreeMap::<String, Vec<bm_core::memory::MemoryFacetOwnerVersion>>::new();
    let mut posting_revisions =
        BTreeMap::<String, Vec<bm_core::memory::MemoryFacetPostingRevision>>::new();
    let mut rebuilt = Vec::with_capacity(snapshot.json_docs.len());
    let mut manifest_docs = BTreeMap::<String, StoreSnapshotJsonDoc>::new();

    for mut doc in snapshot.json_docs.drain(..) {
        match doc.namespace.as_str() {
            bm_core::memory::MEMORY_FACET_INDEX_NAMESPACE => {
                let facet = bm_core::compact_runtime::json::from_value::<
                    bm_core::memory::MemoryFacetIndexDoc,
                >(doc.value.clone())
                .map_err(|error| Error::config("memory_space_export", error.to_string()))?;
                if retained_owners.contains(&facet.owner_ref) {
                    let facet_scope_id = facet_scope_id(facet.owner_ref.owner_plane)?;
                    if !facet
                        .subject_ids
                        .iter()
                        .any(|subject| subject == facet_scope_id)
                    {
                        return Err(Error::config(
                            "memory_space_export",
                            "facet owner differs from its canonical projected owner lane",
                        ));
                    }
                    owner_versions
                        .entry(facet_scope_id.to_string())
                        .or_default()
                        .push(bm_core::memory::MemoryFacetOwnerVersion {
                            owner_ref: facet.owner_ref.clone(),
                            owner_revision: facet.owner_revision,
                            facet_index_revision: facet.facet_index_revision,
                        });
                    rebuilt.push(doc);
                }
            }
            bm_core::memory::MEMORY_FACET_POSTING_NAMESPACE => {
                if doc.value.get("posting_revisions").is_some() {
                    let manifest = bm_core::compact_runtime::json::from_value::<
                        bm_core::memory::MemoryFacetIndexManifest,
                    >(doc.value.clone())
                    .map_err(|error| Error::config("memory_space_export", error.to_string()))?;
                    let expected_key = bm_core::memory::memory_facet_manifest_key(
                        &scope.memory_space_id,
                        &manifest.subject_id,
                    )
                    .map_err(|error| Error::config("memory_space_export", format!("{error:?}")))?;
                    if manifest.memory_space_id != scope.memory_space_id
                        || (manifest.subject_id != scope.memory_space_id
                            && manifest.subject_id != scope.mounted_subject_id)
                        || doc.key != expected_key
                    {
                        return Err(Error::config(
                            "memory_space_export",
                            "facet manifest is outside the exact archive scope",
                        ));
                    }
                    if manifest_docs.insert(manifest.subject_id, doc).is_some() {
                        return Err(Error::config(
                            "memory_space_export",
                            "projected facet closure contains a duplicate owner-lane manifest",
                        ));
                    }
                    continue;
                }
                let mut posting = bm_core::compact_runtime::json::from_value::<
                    bm_core::memory::MemoryFacetPostingDoc,
                >(doc.value.clone())
                .map_err(|error| Error::config("memory_space_export", error.to_string()))?;
                posting
                    .owner_versions
                    .retain(|version| retained_owners.contains(&version.owner_ref));
                if !posting.owner_versions.is_empty() {
                    for owner in &posting.owner_versions {
                        if facet_scope_id(owner.owner_ref.owner_plane)? != posting.subject_id {
                            return Err(Error::config(
                                "memory_space_export",
                                "facet posting mixes canonical owner lanes",
                            ));
                        }
                    }
                    posting.owner_versions.compact_sort();
                    doc.value = bm_core::compact_runtime::json::to_value(&posting)
                        .map_err(|error| Error::config("memory_space_export", error.to_string()))?;
                    posting_revisions
                        .entry(posting.subject_id)
                        .or_default()
                        .push(bm_core::memory::MemoryFacetPostingRevision {
                            posting_key: posting.posting_key,
                            revision: posting.revision,
                        });
                    rebuilt.push(doc);
                }
            }
            _ => rebuilt.push(doc),
        }
    }

    for (facet_scope_id, mut owner_versions) in owner_versions {
        owner_versions.compact_sort();
        let mut posting_revisions = posting_revisions
            .remove(&facet_scope_id)
            .unwrap_or_default();
        posting_revisions.compact_sort();
        let mut manifest_doc = manifest_docs.remove(&facet_scope_id).ok_or_else(|| {
            Error::config(
                "memory_space_export",
                "retained governed owners require their exact owner-lane facet manifest",
            )
        })?;
        let mut manifest = bm_core::compact_runtime::json::from_value::<
            bm_core::memory::MemoryFacetIndexManifest,
        >(manifest_doc.value.clone())
        .map_err(|error| Error::config("memory_space_export", error.to_string()))?;
        manifest.owner_versions = owner_versions;
        manifest.posting_revisions = posting_revisions;
        manifest.owner_doc_count = manifest.owner_versions.len();
        manifest.posting_doc_count = manifest.posting_revisions.len();
        manifest_doc.value = bm_core::compact_runtime::json::to_value(manifest)
            .map_err(|error| Error::config("memory_space_export", error.to_string()))?;
        rebuilt.push(manifest_doc);
    }
    snapshot.json_docs = rebuilt;
    Ok(())
}

pub(super) fn rebuild_projected_graph_closure(
    snapshot: &mut StoreSnapshot,
    scope: &MemorySpaceScope,
    retained_owners: &BTreeSet<bm_core::memory::GovernedMemoryOwnerRef>,
) -> Result<()> {
    if !snapshot
        .json_docs
        .iter()
        .any(|doc| is_memory_graph_namespace(&doc.namespace))
    {
        return Ok(());
    }
    let revisions = governed_snapshot_owner_revisions(snapshot)?;
    rebuild_graph_with_owners(
        snapshot,
        scope,
        |owner| Ok(retained_owners.contains(owner)),
        |owner| {
            revisions.get(owner).copied().ok_or_else(|| {
                Error::config(
                    "memory_space_export",
                    "retained graph membership owner is missing",
                )
            })
        },
    )
}

pub(crate) fn rebuild_graph_with_owners(
    snapshot: &mut StoreSnapshot,
    scope: &MemorySpaceScope,
    mut retained: impl FnMut(&bm_core::memory::GovernedMemoryOwnerRef) -> Result<bool>,
    mut revision: impl FnMut(&bm_core::memory::GovernedMemoryOwnerRef) -> Result<u64>,
) -> Result<()> {
    let graph_docs = snapshot
        .json_docs
        .iter()
        .filter(|doc| is_memory_graph_namespace(&doc.namespace))
        .collect::<Vec<_>>();
    if graph_docs.is_empty() {
        return Ok(());
    }
    let manifests = graph_docs
        .iter()
        .filter(|doc| doc.namespace == bm_core::memory::MEMORY_GRAPH_MANIFEST_NAMESPACE)
        .map(|doc| {
            bm_core::compact_runtime::json::from_value::<bm_core::memory::MemoryGraphScopeManifest>(
                doc.value.clone(),
            )
            .map_err(|error| Error::config("memory_space_export", error.to_string()))
        })
        .collect::<Result<Vec<_>>>()?;
    if manifests.len() != 1 {
        return Err(Error::config(
            "memory_space_export",
            "projected graph closure requires exactly one scope manifest",
        ));
    }
    let manifest = &manifests[0];
    if manifest.memory_space_id != scope.memory_space_id
        || manifest.mounted_subject_id != scope.mounted_subject_id
    {
        return Err(Error::config(
            "memory_space_export",
            "projected graph manifest is outside the requested scope",
        ));
    }

    let memberships = graph_docs
        .iter()
        .filter(|doc| doc.namespace == bm_core::memory::MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE)
        .map(|doc| {
            bm_core::compact_runtime::json::from_value::<
                    bm_core::memory::MemoryGraphNodeMembership,
                >(doc.value.clone())
                .map_err(|error| Error::config("memory_space_export", error.to_string()))
        })
        .filter_map(|row| match row {
            Ok(membership) => match retained(&membership.owner_ref) {
                Ok(true) => Some(Ok(membership)),
                Ok(false) => None,
                Err(error) => Some(Err(error)),
            },
            Err(error) => Some(Err(error)),
        })
        .collect::<Result<Vec<_>>>()?;
    if memberships.is_empty() {
        snapshot
            .json_docs
            .retain(|doc| !is_memory_graph_namespace(&doc.namespace));
        return Ok(());
    }
    let retained_node_ids = memberships
        .iter()
        .map(|membership| membership.node_id.clone())
        .collect_btree_set();
    let nodes_by_id = graph_docs
        .iter()
        .filter(|doc| doc.namespace == bm_core::memory::MEMORY_GRAPH_NODE_NAMESPACE)
        .map(|doc| {
            let node =
                bm_core::compact_runtime::json::from_value::<bm_core::memory::MemoryGraphNode>(
                    doc.value.clone(),
                )
                .map_err(|error| Error::config("memory_space_export", error.to_string()))?;
            Ok((node.node_id.clone(), node))
        })
        .try_collect_btree_map()?;
    let nodes = retained_node_ids
        .iter()
        .map(|node_id| {
            nodes_by_id.get(node_id).cloned().ok_or_else(|| {
                Error::config(
                    "memory_space_export",
                    "retained graph node membership is missing its document",
                )
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let edges = graph_docs
        .iter()
        .filter(|doc| doc.namespace == bm_core::memory::MEMORY_GRAPH_EDGE_NAMESPACE)
        .map(|doc| {
            bm_core::compact_runtime::json::from_value::<bm_core::memory::MemoryGraphEdge>(
                doc.value.clone(),
            )
            .map_err(|error| Error::config("memory_space_export", error.to_string()))
        })
        .collect::<Result<Vec<_>>>()?
        .into_iter()
        .filter(|edge| {
            retained_node_ids.contains(&edge.from_node_id)
                && retained_node_ids.contains(&edge.to_node_id)
        })
        .collect::<Vec<_>>();
    let required_backlink_sources = nodes
        .iter()
        .flat_map(|node| node.evidence_refs.iter().cloned())
        .chain(
            edges
                .iter()
                .flat_map(|edge| edge.evidence_refs.iter().cloned()),
        )
        .collect_btree_set();
    let backlinks_by_source = graph_docs
        .iter()
        .filter(|doc| doc.namespace == bm_core::memory::MEMORY_GRAPH_BACKLINK_NAMESPACE)
        .map(|doc| {
            let backlink = bm_core::compact_runtime::json::from_value::<
                bm_core::memory::EvidenceBacklink,
            >(doc.value.clone())
            .map_err(|error| Error::config("memory_space_export", error.to_string()))?;
            Ok((backlink.source_id.clone(), backlink))
        })
        .try_collect_btree_map()?;
    let backlinks = required_backlink_sources
        .iter()
        .map(|source_id| {
            backlinks_by_source.get(source_id).cloned().ok_or_else(|| {
                Error::config(
                    "memory_space_export",
                    "retained graph evidence is missing its backlink",
                )
            })
        })
        .collect::<Result<Vec<_>>>()?;

    let owner_bindings = memberships
        .iter()
        .map(|membership| {
            let owner_revision = revision(&membership.owner_ref)?;
            Ok(bm_core::memory::MemoryGraphOwnerBinding {
                node_id: membership.node_id.clone(),
                owner_ref: membership.owner_ref.clone(),
                owner_revision,
                visible: true,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let persistence = bm_core::memory::build_memory_graph_persistence_plan(
        scope.memory_space_id.clone(),
        scope.mounted_subject_id.clone(),
        manifest.manifest_generation,
        nodes.clone(),
        edges.clone(),
        backlinks.clone(),
        owner_bindings,
    );
    if !persistence.accepted {
        return Err(Error::config(
            "memory_space_export",
            format!(
                "projected graph closure rebuild failed: {}",
                persistence.failures.join(",")
            ),
        ));
    }

    snapshot
        .json_docs
        .retain(|doc| !is_memory_graph_namespace(&doc.namespace));
    append_projected_graph_closure(snapshot, nodes, edges, backlinks, persistence)?;
    Ok(())
}

fn governed_snapshot_owner_revisions(
    snapshot: &StoreSnapshot,
) -> Result<BTreeMap<bm_core::memory::GovernedMemoryOwnerRef, u64>> {
    let mut revisions = BTreeMap::new();
    for doc in &snapshot.json_docs {
        let owner = if doc.namespace == "long_term" {
            let owner = bm_core::compact_runtime::json::from_value::<
                bm_core::memory::LongTermMemoryEntry,
            >(doc.value.clone())
            .map_err(|error| Error::config("memory_space_export", error.to_string()))?;
            Some((
                bm_core::memory::GovernedMemoryOwnerRef::new(
                    bm_core::memory::GovernedMemoryOwnerPlane::LongTerm,
                    owner.id,
                ),
                owner.owner_revision,
            ))
        } else if doc.namespace == GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE {
            let owner = bm_core::compact_runtime::json::from_value::<
                bm_core::memory::GovernedEvidenceDocument,
            >(doc.value.clone())
            .map_err(|error| Error::config("memory_space_export", error.to_string()))?;
            Some((
                bm_core::memory::GovernedMemoryOwnerRef::new(
                    bm_core::memory::GovernedMemoryOwnerPlane::EvidenceDocument,
                    owner.document_id,
                ),
                owner.owner_revision,
            ))
        } else {
            None
        };
        if let Some((owner_ref, revision)) = owner {
            if revisions.insert(owner_ref, revision).is_some() {
                return Err(Error::config(
                    "memory_space_export",
                    "duplicate governed owner in projected snapshot",
                ));
            }
        }
    }
    Ok(revisions)
}

fn append_projected_graph_closure(
    snapshot: &mut StoreSnapshot,
    nodes: Vec<bm_core::memory::MemoryGraphNode>,
    edges: Vec<bm_core::memory::MemoryGraphEdge>,
    backlinks: Vec<bm_core::memory::EvidenceBacklink>,
    persistence: bm_core::memory::MemoryGraphPersistencePlan,
) -> Result<()> {
    let node_memberships = persistence
        .node_memberships
        .iter()
        .map(|membership| (membership.node_id.clone(), membership))
        .collect_btree_map();
    let edge_memberships = persistence
        .edge_memberships
        .iter()
        .map(|membership| (membership.edge_id.clone(), membership))
        .collect_btree_map();
    let backlink_memberships = persistence
        .backlink_memberships
        .iter()
        .map(|membership| (membership.backlink_key.clone(), membership))
        .collect_btree_map();
    for node in nodes {
        let membership = node_memberships.get(&node.node_id).ok_or_else(|| {
            Error::config(
                "memory_space_export",
                "rebuilt graph node membership is missing",
            )
        })?;
        push_projected_json(
            snapshot,
            bm_core::memory::MEMORY_GRAPH_NODE_NAMESPACE,
            &membership.document_key,
            node,
        )?;
    }
    for edge in edges {
        let membership = edge_memberships.get(&edge.edge_id).ok_or_else(|| {
            Error::config(
                "memory_space_export",
                "rebuilt graph edge membership is missing",
            )
        })?;
        push_projected_json(
            snapshot,
            bm_core::memory::MEMORY_GRAPH_EDGE_NAMESPACE,
            &membership.document_key,
            edge,
        )?;
    }
    for backlink in backlinks {
        let backlink_key =
            bm_core::memory::memory_graph_backlink_key(&backlink.source_kind, &backlink.source_id);
        let membership = backlink_memberships.get(&backlink_key).ok_or_else(|| {
            Error::config(
                "memory_space_export",
                "rebuilt graph backlink membership is missing",
            )
        })?;
        push_projected_json(
            snapshot,
            bm_core::memory::MEMORY_GRAPH_BACKLINK_NAMESPACE,
            &membership.document_key,
            backlink,
        )?;
    }
    for membership in persistence.node_memberships {
        push_projected_json(
            snapshot,
            bm_core::memory::MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE,
            &membership.membership_key.clone(),
            membership,
        )?;
    }
    for membership in persistence.edge_memberships {
        push_projected_json(
            snapshot,
            bm_core::memory::MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE,
            &membership.membership_key.clone(),
            membership,
        )?;
    }
    for membership in persistence.backlink_memberships {
        push_projected_json(
            snapshot,
            bm_core::memory::MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE,
            &membership.membership_key.clone(),
            membership,
        )?;
    }
    for index in persistence.recall_indexes {
        push_projected_json(
            snapshot,
            bm_core::memory::MEMORY_GRAPH_INDEX_NAMESPACE,
            &index.index_key.clone(),
            index,
        )?;
    }
    let revision = persistence
        .revision
        .ok_or_else(|| Error::config("memory_space_export", "rebuilt graph revision is missing"))?;
    push_projected_json(
        snapshot,
        bm_core::memory::MEMORY_GRAPH_REVISION_NAMESPACE,
        &revision.revision_key.clone(),
        revision,
    )?;
    let manifest = persistence
        .scope_manifest
        .ok_or_else(|| Error::config("memory_space_export", "rebuilt graph manifest is missing"))?;
    let manifest_key = bm_core::memory::memory_graph_scope_manifest_key(
        &manifest.memory_space_id,
        &manifest.mounted_subject_id,
    );
    push_projected_json(
        snapshot,
        bm_core::memory::MEMORY_GRAPH_MANIFEST_NAMESPACE,
        &manifest_key,
        manifest,
    )?;
    snapshot.json_docs.compact_sort_by(|left, right| {
        left.namespace
            .cmp(&right.namespace)
            .then_with(|| left.key.cmp(&right.key))
    });
    Ok(())
}

pub(super) fn push_projected_json(
    snapshot: &mut StoreSnapshot,
    namespace: &str,
    key: &str,
    value: impl serde::Serialize,
) -> Result<()> {
    snapshot.json_docs.push(StoreSnapshotJsonDoc {
        namespace: namespace.to_string(),
        key: key.to_string(),
        value: bm_core::compact_runtime::json::to_value(value)
            .map_err(|error| Error::config("memory_space_export", error.to_string()))?,
    });
    Ok(())
}

pub(super) fn thick_snapshot_doc_requires_private_export(
    doc: &StoreSnapshotJsonDoc,
) -> Option<bool> {
    match doc.namespace.as_str() {
        store_internal::schema::AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE => Some(
            bm_core::compact_runtime::json::from_value::<
                bm_core::skills::AgentToolExperienceRevisionMaterialV4,
            >(doc.value.clone())
            .map(|owner| !owner.privacy_class.projection_content_allowed())
            .unwrap_or(true),
        ),
        GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE => {
            Some(
                bm_core::compact_runtime::json::from_value::<
                    bm_core::memory::GovernedEvidenceDocument,
                >(doc.value.clone())
                .map(|document| !document.privacy.projection_content_allowed())
                .unwrap_or(true),
            )
        }
        bm_core::memory::MEMORY_FACET_INDEX_NAMESPACE => Some(
            bm_core::compact_runtime::json::from_value::<bm_core::memory::MemoryFacetIndexDoc>(
                doc.value.clone(),
            )
            .map(|facet| !facet.privacy.projection_content_allowed())
            .unwrap_or(true),
        ),
        _ => None,
    }
}
