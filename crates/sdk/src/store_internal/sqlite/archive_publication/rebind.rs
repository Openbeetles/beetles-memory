//! Restore the digests of incoming indexes when their authorized public turn
//! projected away learning material retained by the mounted subject.
use super::*;
use crate::store_internal::{
    recall_index::{RecallIndexAddress, RecallIndexAddressKind},
    schema::{self, RecallOwnerScopeBinding},
};
use sha2::{Digest, Sha256};

fn missing() -> Error {
    Error::config_code(STAGE, "retained_archive_source_missing")
}
fn json(error: serde_json::Error) -> Error {
    Error::config(STAGE, error.to_string())
}

fn blob(db: &Connection, id: i64, ns: &str, key: &str, limit: usize) -> Result<Vec<u8>> {
    let found:Option<Option<Vec<u8>>>=db.prepare_cached("SELECT CASE WHEN length(value_blob)<=?4 THEN value_blob END FROM bm_blob_rows WHERE born=?1 AND namespace=?2 AND key=?3")
        .map_err(sql)?.query_row(params![id,ns,key,i64::try_from(limit).unwrap_or(i64::MAX)], |r| r.get(0)).optional().map_err(sql)?;
    found.flatten().ok_or_else(missing)
}

fn rebuild(
    db: &Connection,
    id: i64,
    doc: &StoreSnapshotJsonDoc,
    capacity: StoreCapacityBudget,
) -> Result<Value> {
    if doc.namespace == schema::RECALL_OWNER_SCOPE_BINDING_NAMESPACE {
        let owner: RecallOwnerScopeBinding =
            bm_core::compact_runtime::json::from_value_ref(&doc.value).map_err(json)?;
        owner.validate()?;
        let bytes = match owner.owner_kind.as_str() {
            "json" => serde_json::to_vec(
                &super::target::candidate(
                    db,
                    id,
                    &owner.owner_namespace,
                    &owner.owner_key,
                    capacity.snapshot_max_bytes,
                )?
                .ok_or_else(missing)?,
            )
            .map_err(json)?,
            "blob" => blob(
                db,
                id,
                &owner.owner_namespace,
                &owner.owner_key,
                capacity.blob_max_bytes,
            )?,
            _ => return Err(missing()),
        };
        return serde_json::to_value(RecallOwnerScopeBinding::build(
            &owner.memory_space_id,
            &owner.mounted_subject_id,
            &owner.owner_kind,
            &owner.owner_namespace,
            &owner.owner_key,
            &format!("sha256:{:x}", Sha256::digest(&bytes)),
        )?)
        .map_err(json);
    }
    crate::disclosed_recall_manifest_document(doc, |entries| {
        entries
            .iter()
            .map(|entry| match entry.kind {
                RecallIndexAddressKind::Json => RecallIndexAddress::json(
                    &entry.namespace,
                    &entry.key,
                    entry.revision,
                    entry.updated_at,
                    &super::target::candidate(
                        db,
                        id,
                        &entry.namespace,
                        &entry.key,
                        capacity.snapshot_max_bytes,
                    )?
                    .ok_or_else(missing)?,
                ),
                RecallIndexAddressKind::Blob => RecallIndexAddress::blob(
                    &entry.namespace,
                    &entry.key,
                    entry.revision,
                    entry.updated_at,
                    &blob(
                        db,
                        id,
                        &entry.namespace,
                        &entry.key,
                        capacity.blob_max_bytes,
                    )?,
                ),
            })
            .collect()
    })?
    .ok_or_else(missing)
}

impl SqliteStoreEngine {
    pub(super) fn rebind_retained_archive_sources(
        &self,
        id: i64,
        scope: &StoreScopedProjectionScope,
        expected: Stamp,
        admission: &mut impl FnMut() -> Result<StoreTransactionAdmission>,
    ) -> Result<()> {
        let capacity = admission()?.operation_capacity();
        for ns in schema::store_memory_space_archive_json_namespaces()
            .filter(|ns| crate::store_internal::transaction::is_recall_manifest(ns))
            .chain(std::iter::once(
                schema::RECALL_OWNER_SCOPE_BINDING_NAMESPACE,
            ))
        {
            let mut after = String::new();
            loop {
                let next=self.read_at_target_stamp(&expected,scope,|db|{
                    let key:Option<String>=db.prepare_cached("SELECT key FROM bm_kv_rows WHERE born=?1 AND namespace=?2 AND key>?3 ORDER BY key LIMIT 1").map_err(sql)?
                        .query_row(params![id,ns,after],|r|r.get(0)).optional().map_err(sql)?;
                    let Some(key)=key else{return Ok(None)};
                    let value=super::target::candidate(db,id,ns,&key,capacity.snapshot_max_bytes)?.ok_or_else(missing)?;
                    let doc=StoreSnapshotJsonDoc{namespace:ns.into(),key:key.clone(),value};
                    let update=rebuild(db,id,&doc,capacity)?;
                    Ok(Some((key,(doc.value!=update).then_some(update))))
                })?;
                let Some((key, update)) = next else { break };
                if let Some(update) = update {
                    let raw = serde_json::to_string(&update).map_err(json)?;
                    if raw.len() > capacity.import_max_bytes.min(capacity.snapshot_max_bytes) {
                        return Err(store_budget_error(
                            "retained archive index exceeds its working set",
                        ));
                    }
                    self.archive_write(&admission()?,|db|{
                        pending(db,id,scope,expected)?;
                        if db.execute("UPDATE bm_kv_rows SET value_json=?4 WHERE born=?1 AND namespace=?2 AND key=?3",params![id,ns,key,raw]).map_err(sql)?!=1{return Err(missing())}
                        Ok(())
                    })?;
                }
                after = key;
            }
        }
        Ok(())
    }
}
