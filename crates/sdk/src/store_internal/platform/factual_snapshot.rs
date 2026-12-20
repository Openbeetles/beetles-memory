//! Immutable factual topology is shared by full snapshots and SQLite owner visitors.
use super::*;
use serde_json::Value;
pub(crate) trait FactualSnapshotAuthority {
    fn scope(&self) -> (&str, &str);
    fn extend_owners(
        &self,
        space: &str,
        subject: &str,
        owners: &mut BTreeSet<GovernedMemoryOwnerRef>,
    ) -> Result<()>;
    fn owner_state(
        &self,
        space: &str,
        owner: &GovernedMemoryOwnerRef,
    ) -> Result<BackendTransactionState>;
}
pub(crate) fn factual_subjects(
    namespace: &str,
    value: &serde_json::Value,
) -> Result<Vec<(String, String)>> {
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

pub(super) fn validate_complete_snapshot_facet_graph_closure(
    snapshot_json: &BTreeMap<(String, String), serde_json::Value>,
) -> Result<()> {
    validate_snapshot_topology(snapshot_json, None)
}

/// Carries canonical, bounded facet and graph data. Large authority bodies are
/// fetched one owner at a time and immediately reduced to their verified metadata.
pub(crate) fn validate_snapshot_topology(
    snapshot_json: &BTreeMap<(String, String), Value>,
    source: Option<&dyn FactualSnapshotAuthority>,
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

    fn matches_scope(
        namespace: &str,
        value: &serde_json::Value,
        memory_space_id: &str,
        mounted_subject_id: &str,
    ) -> Result<bool> {
        if !SCOPE_BEARING_NAMESPACES.contains(&namespace) {
            return Ok(false);
        }
        Ok(factual_subjects(namespace, value)?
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
            scopes.extend(factual_subjects(namespace, value)?);
        }
    }
    if let Some(reader) = source {
        let (space, subject) = reader.scope();
        scopes.clear();
        scopes.insert((space.into(), subject.into()));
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
        let mut owners = BTreeSet::new();
        if let Some(reader) = source {
            reader.extend_owners(&memory_space_id, &mounted_subject_id, &mut owners)?;
        }
        if !facet_batch.mutations.is_empty() || !owners.is_empty() {
            super::graph_facet_post_image::facet_post_image(
                &facet_batch,
                &state,
                &state,
                source,
                &owners,
                super::graph_facet_post_image::FacetPostImageMode::FullSnapshot,
            )?;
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
            super::graph_facet_post_image::graph_post_image(
                &graph_batch,
                &state,
                &state,
                false,
                source,
                &owners,
            )?;
        }
    }
    Ok(())
}
