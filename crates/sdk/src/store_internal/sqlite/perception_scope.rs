use super::*;
use crate::store_internal::perception::*;

pub(super) const NAMESPACES: &[&str] = &[
    PERCEPTION_EPISODE_NAMESPACE,
    PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE,
    PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE,
    PERCEPTION_TURN_TAINT_NAMESPACE,
    PERCEPTION_SOURCE_FENCE_NAMESPACE,
    PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE,
    PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE,
    PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE,
    PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE,
];

/// Visual evidence, source counts and taints can outlive a turn. Their keys
/// hash the complete source identity, so conversation roots cannot list them.
/// Select addresses only; the common projection still checks each typed owner.
pub(super) fn extend_subject_roots(
    db: &Connection,
    request: &crate::StoreScopedProjectionRequest,
    subject: &str,
    capacity: StoreCapacityBudget,
    pending: &mut BTreeSet<(String, String)>,
) -> Result<()> {
    const STAGE: &str = "store_scoped_projection";
    let mut stmt = db.prepare_cached(
        "SELECT CASE WHEN octet_length(key)<=?4 THEN key END FROM bm_kv
         WHERE namespace=?1
           AND coalesce(value_json ->> '$.memory_space_id', value_json ->> '$.source.memory_space_id')=?2
           AND coalesce(value_json ->> '$.subject_id', value_json ->> '$.source.subject_id')=?3",
    ).map_err(|e| Error::storage(STAGE, e))?;
    for namespace in request
        .json_namespaces
        .iter()
        .filter(|ns| NAMESPACES.contains(&ns.as_str()))
    {
        let mut rows = stmt
            .query(params![
                namespace,
                request.scope.memory_space_id,
                subject,
                i64::try_from(capacity.logical_key_max_bytes).unwrap_or(i64::MAX)
            ])
            .map_err(|e| Error::storage(STAGE, e))?;
        while let Some(row) = rows.next().map_err(|e| Error::storage(STAGE, e))? {
            let key: Option<String> = row.get(0).map_err(|e| Error::storage(STAGE, e))?;
            let key = key.ok_or_else(|| {
                store_budget_error("scoped visual key exceeds operation capacity")
            })?;
            pending.insert((namespace.to_owned(), key));
            if pending.len() > capacity.kv_max_entries {
                return Err(store_budget_error(
                    "scoped visual addresses exceed operation capacity",
                ));
            }
        }
    }
    Ok(())
}
