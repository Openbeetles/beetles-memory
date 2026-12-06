//! Native scoped archive roots and bounded dependency traversal.
use super::*;
use crate::store_internal::{
    recall_index::{ArchiveRecallAddress, ARCHIVE_RECALL_ADDRESS_NAMESPACE},
    transcript_query::TRANSCRIPT_CATALOG_HEAD_NAMESPACE,
};

pub(super) fn json_prefix_keys(
    connection: &Connection,
    namespace: &str,
    prefix: &str,
    after: &str,
    limit: usize,
) -> Result<Vec<String>> {
    const STAGE: &str = "store_immutable_read_session";
    let mut stmt = connection.prepare_cached(
        "SELECT key FROM bm_kv WHERE namespace=?1 AND key>=?2 AND key<>?3 ORDER BY key LIMIT ?4",
    ).map_err(|error| Error::storage(STAGE, error))?;
    let mut rows = stmt
        .query(params![
            namespace,
            prefix.max(after),
            after,
            i64::try_from(limit).unwrap_or(i64::MAX)
        ])
        .map_err(|error| Error::storage(STAGE, error))?;
    let mut keys = Vec::new();
    while let Some(row) = rows.next().map_err(|error| Error::storage(STAGE, error))? {
        let key = row
            .get_ref(0)
            .map_err(|error| Error::storage(STAGE, error))?
            .as_str()
            .map_err(|error| Error::storage(STAGE, error))?;
        if !key.starts_with(prefix) {
            break;
        }
        keys.push(key.to_owned());
    }
    Ok(keys)
}

pub(super) fn read_scoped_json_exact(
    connection: &Connection,
    request: &crate::StoreScopedProjectionRequest,
    capacity: StoreCapacityBudget,
) -> Result<ScopedJsonRead> {
    let mut documents = BTreeMap::new();
    let mut logical_bytes = 0_usize;
    let mut observed = BTreeSet::new();
    let mut pending = scoped_projection_root_addresses(&request.json_namespaces, &request.scope)?
        .into_iter()
        .collect_btree_set();
    if let Some(subject) = request.scope.mounted_subject_id() {
        perception_scope::extend_subject_roots(
            connection,
            request,
            subject,
            capacity,
            &mut pending,
        )?;
        let space = &request.scope.memory_space_id;
        for (namespace, prefix) in [
            (
                ARCHIVE_RECALL_ADDRESS_NAMESPACE,
                ArchiveRecallAddress::prefix(space, subject, None)?,
            ),
            (
                "continuity_capsule",
                crate::store_internal::platform::continuity_capsule_owner_prefix(space, subject),
            ),
        ] {
            if request.json_namespaces.iter().any(|ns| ns == namespace) {
                let slots = capacity.kv_max_entries.saturating_sub(pending.len());
                let keys =
                    json_prefix_keys(connection, namespace, &prefix, "", slots.saturating_add(1))?;
                if keys.len() > slots {
                    return Err(store_budget_error(
                        "scoped archive addresses exceed operation capacity",
                    ));
                }
                pending.extend(keys.into_iter().map(|key| (namespace.to_owned(), key)));
            }
        }
        if request
            .json_namespaces
            .iter()
            .any(|ns| ns == TRANSCRIPT_CATALOG_HEAD_NAMESPACE)
        {
            let keys = transcript_index::scoped_document_keys(
                connection,
                &request.scope.memory_space_id,
                subject,
                capacity.kv_max_entries,
            )?;
            pending.extend(
                keys.into_iter()
                    .map(|key| (TRANSCRIPT_CATALOG_HEAD_NAMESPACE.to_owned(), key)),
            );
        }
    }
    while !pending.is_empty() {
        // An outgoing edge is determined by its individual owner. Expand every
        // admitted owner once; the final closure checks still see all records.
        let mut frontier = BTreeMap::new();
        for (namespace, key) in std::mem::take(&mut pending) {
            if !observed.insert((namespace.clone(), key.clone())) {
                continue;
            }
            if observed.len() > capacity.kv_max_entries {
                return Err(Error::config_code(
                    "store_scoped_projection_budget_exceeded",
                    "scoped_keys_exceed_operation_budget",
                ));
            }
            let remaining = capacity.snapshot_max_bytes - logical_bytes;
            if let Some((bytes, value)) = cell::json_with_size(
                connection,
                &namespace,
                &key,
                remaining,
                "store_scoped_projection",
                || {
                    Error::config_code(
                        "store_scoped_projection_budget_exceeded",
                        "scoped_json_exceeds_operation_budget",
                    )
                },
            )? {
                logical_bytes += bytes;
                frontier.insert((namespace, key), value);
            }
        }
        let dependencies = scoped_projection_dependency_addresses(
            &frontier,
            &request.json_namespaces,
            &request.scope,
            capacity.kv_max_entries,
        )?;
        documents.append(&mut frontier);
        pending.extend(
            dependencies
                .into_iter()
                .filter(|address| !observed.contains(address)),
        );
    }
    crate::store_internal::transaction::validate_scoped_recall_manifest_documents(
        &documents,
        &BTreeMap::new(),
        &request.scope,
    )?;
    crate::store_internal::transaction::validate_scoped_control_plane_documents(
        &documents,
        &request.scope,
        capacity.kv_max_entries,
    )?;
    Ok(ScopedJsonRead {
        documents,
        logical_bytes,
    })
}
