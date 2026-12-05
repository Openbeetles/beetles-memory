//! Reverse source ownership is local state. Reconstruct a missing root in the
//! hidden generation and keep any existing same-image root and its dependents.
use super::*;
use crate::store_internal::{procedural_feedback::source_dependents, schema};
use bm_core::memory::ProceduralSourceDependentsRootV1;

impl SqliteStoreEngine {
    pub(super) fn prepare_private_source_roots(
        &self,
        id: i64,
        scope: &StoreScopedProjectionScope,
        expected: Stamp,
        mut admission: impl FnMut() -> Result<StoreTransactionAdmission>,
    ) -> Result<u64> {
        let mut added = 0u64;
        let transaction =
            crate::store_internal::platform::scoped_projection_source::transaction_id(scope);
        for ns in [
            schema::LONG_TERM_HEAD_MANIFEST_NAMESPACE,
            crate::store_internal::GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE,
        ] {
            let mut after = String::new();
            loop {
                let budget = admission()?;
                let cap = budget.operation_capacity();
                let next=self.read_at_target_stamp(&expected,scope,|db|{
                    let key:Option<String>=db.prepare_cached("SELECT key FROM bm_kv_rows WHERE born=?1 AND namespace=?2 AND key>?3 ORDER BY key LIMIT 1")
                        .map_err(sql)?.query_row(params![id,ns,after],|r|r.get(0)).optional().map_err(sql)?;
                    let Some(key)=key else{return Ok(None)};
                    let full=super::super::cell::VerificationImage::full;
                    let mut room=cap.snapshot_max_bytes;
                    let mut rows=cap.kv_max_entries;
                    let mut read=|ns:&str,key:&str|->Result<Option<Value>>{
                        rows=rows.checked_sub(1).ok_or_else(full)?;
                        room=room.checked_sub(ns.len()+key.len()).ok_or_else(full)?;
                        let doc=super::target::candidate(db,id,ns,key,room)?;
                        if let Some(value)=&doc{room=room.checked_sub(crate::store_internal::transaction::serialized_len(value)?).ok_or_else(full)?;}
                        Ok(doc)
                    };
                    let value=read(ns,&key)?.ok_or_else(super::documents::target_conflict)?;
                    let root=source_dependents::private_restore_root(ns,&value,&scope.memory_space_id,&transaction,&mut read)?;
                    let existing=super::super::cell::json(db,schema::PROCEDURAL_SOURCE_DEPENDENTS_NAMESPACE,&root.physical_key,room,STAGE)?;
                    if let Some(value)=existing{
                        let live:ProceduralSourceDependentsRootV1=serde_json::from_value(value).map_err(|e|Error::config(STAGE,e.to_string()))?;
                        live.validate()?;
                        if live.owner_ref!=root.owner_ref || live.memory_space_id!=root.memory_space_id || live.current!=root.current {
                            return Err(super::documents::target_conflict());
                        }
                        return Ok(Some((key,None)))
                    }
                    // A source that was already live with a missing reverse root is
                    // damaged. Reconstructing it here could discard local consumers.
                    if db.prepare_cached("SELECT EXISTS(SELECT 1 FROM bm_kv WHERE namespace=?1 AND key=?2)").map_err(sql)?
                        .query_row(params![ns,key],|r|r.get::<_,bool>(0)).map_err(sql)?{
                        return Err(super::documents::target_conflict())
                    }
                    let address=root.physical_key.clone();
                    let raw=serde_json::to_string(&serde_json::to_value(root).map_err(|e|Error::config(STAGE,e.to_string()))?).map_err(|e|Error::config(STAGE,e.to_string()))?;
                    if raw.len()>cap.snapshot_max_bytes.min(cap.import_max_bytes){return Err(full())}
                    Ok(Some((key,Some((address,raw)))))
                })?;
                let Some((key, create)) = next else { break };
                if let Some((address, raw)) = create {
                    self.archive_write(&budget,|db|{
                        pending(db,id,scope,expected)?;
                        db.execute("INSERT INTO bm_kv_rows(namespace,key,value_json,born) VALUES(?1,?2,?3,?4)",params![schema::PROCEDURAL_SOURCE_DEPENDENTS_NAMESPACE,address,raw,id]).map_err(sql)?;
                        db.execute("UPDATE bm_archive_generations SET json_count=json_count+1 WHERE id=?1",[id]).map_err(sql)?;
                        Ok(())
                    })?;
                    added = added
                        .checked_add(1)
                        .ok_or_else(|| Error::config_code(STAGE, "document_count_overflow"))?;
                }
                after = key;
            }
        }
        Ok(added)
    }
}
