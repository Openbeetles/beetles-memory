//! Stage the verified private projection in the mounted store. Intersect the
//! candidate with the actual target graph before publishing its version.
use super::*;
use crate::store_internal::{
    perception, recall_index, schema, transcript_cursor, transcript_query, ArchiveDataRow,
};

fn reject(code: &'static str) -> Error {
    Error::config_code(STAGE, code)
}

fn take(room: &mut usize, bytes: usize) -> Result<()> {
    *room = room
        .checked_sub(bytes)
        .ok_or_else(|| reject("document_batch_exceeds_import_budget"))?;
    Ok(())
}

pub(super) fn target_conflict() -> Error {
    Error::conflict(STAGE,"private archive would change or omit an existing source, retained evidence, or a sibling address")
}

#[derive(Default)]
struct Counts {
    json: i64,
    blobs: i64,
    bytes: i64,
    old_json: i64,
    old_blobs: i64,
    old_bytes: i64,
}

struct Batch<'a> {
    db: &'a Connection,
    id: i64,
    room: usize,
    blob_room: usize,
    capacity: StoreCapacityBudget,
    counts: Counts,
}

impl Batch<'_> {
    fn put_json(
        &mut self,
        scope: &StoreScopedProjectionScope,
        subject: &str,
        doc: StoreSnapshotJsonDoc,
    ) -> Result<()> {
        take(&mut self.room, doc.namespace.len())?;
        take(&mut self.room, doc.key.len())?;
        take(
            &mut self.room,
            crate::store_internal::transaction::serialized_len(&doc.value)?,
        )?;
        super::super::archive_restore_rows::validate_private_doc(&doc, scope, subject)?;
        let mut raw =
            serde_json::to_string(&doc.value).map_err(|e| Error::config(STAGE, e.to_string()))?;
        let old = self.db.prepare_cached(
            "SELECT rowid,CASE WHEN octet_length(value_json)=octet_length(?3) THEN value_json=?3 ELSE 0 END
             FROM bm_kv WHERE namespace=?1 AND key=?2"
        ).map_err(sql)?.query_row(params![doc.namespace,doc.key,raw],
            |r| Ok((r.get::<_,i64>(0)?,r.get::<_,bool>(1)?))).optional().map_err(sql)?;
        if let Some((cell, equal)) = old {
            if !equal
                && doc.namespace
                    == crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE
            {
                let actual = super::super::cell::json(
                    self.db,
                    &doc.namespace,
                    &doc.key,
                    self.capacity.snapshot_max_bytes,
                    STAGE,
                )?
                .ok_or_else(target_conflict)?;
                raw = super::target::protect_turn(actual, &doc.value)?;
                if raw.len()
                    > self
                        .capacity
                        .snapshot_max_bytes
                        .min(self.capacity.import_max_bytes)
                {
                    return Err(store_budget_error(
                        "retained transcript exceeds mounted archive row budget",
                    ));
                }
            }
            self.db
                .prepare_cached("UPDATE bm_kv_rows SET removed=?1 WHERE rowid=?2")
                .map_err(sql)?
                .execute(params![self.id, cell])
                .map_err(sql)?;
            self.counts.old_json += 1;
        }
        self.db
            .prepare_cached(
                "INSERT INTO bm_kv_rows(namespace,key,value_json,born) VALUES(?1,?2,?3,?4)",
            )
            .map_err(sql)?
            .execute(params![doc.namespace, doc.key, raw, self.id])
            .map_err(sql)?;
        self.counts.json += 1;
        Ok(())
    }

    fn put_blob(&mut self, blob: StoreSnapshotBlob) -> Result<()> {
        take(&mut self.room, blob.namespace.len())?;
        take(&mut self.room, blob.key.len())?;
        take(&mut self.room, blob.value.len())?;
        take(&mut self.blob_room, blob.value.len())?;
        if !matches!(
            blob.namespace.as_str(),
            perception::PERCEPTION_MEDIA_NAMESPACE
                | crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE
        ) || !matches!(
            schema::classify_store_blob_address(&blob.namespace, &blob.key, Some(&blob.value))?,
            schema::StoreAddressAdmission::Active(_)
        ) {
            return Err(reject("forbidden_archive_blob"));
        }
        let old=self.db.prepare_cached(
            "SELECT rowid,CASE WHEN length(value_blob)=length(?3) THEN value_blob=?3 ELSE 0 END,length(value_blob)
             FROM bm_blob WHERE namespace=?1 AND key=?2"
        ).map_err(sql)?.query_row(params![blob.namespace,blob.key,blob.value],
            |r| Ok((r.get::<_,i64>(0)?,r.get::<_,bool>(1)?,r.get::<_,i64>(2)?))).optional().map_err(sql)?;
        if let Some((cell, equal, size)) = old {
            if !equal {
                return Err(target_conflict());
            }
            self.db
                .prepare_cached("UPDATE bm_blob_rows SET removed=?1 WHERE rowid=?2")
                .map_err(sql)?
                .execute(params![self.id, cell])
                .map_err(sql)?;
            self.counts.old_blobs += 1;
            self.counts.old_bytes += size;
        }
        self.db
            .prepare_cached(
                "INSERT INTO bm_blob_rows(namespace,key,value_blob,born) VALUES(?1,?2,?3,?4)",
            )
            .map_err(sql)?
            .execute(params![blob.namespace, blob.key, blob.value, self.id])
            .map_err(sql)?;
        self.counts.blobs += 1;
        self.counts.bytes +=
            i64::try_from(blob.value.len()).map_err(|_| reject("document_count_overflow"))?;
        Ok(())
    }
}

impl SqliteStoreEngine {
    pub(crate) fn stage_archive_documents(
        &self,
        id: i64,
        scope: &StoreScopedProjectionScope,
        expected: Stamp,
        rows: Vec<ArchiveDataRow>,
        admission: &StoreTransactionAdmission,
        staging_bytes: usize,
    ) -> Result<()> {
        let subject = scope
            .mounted_subject_id()
            .ok_or_else(|| reject("private_subject_required"))?;
        if rows.is_empty() {
            return Ok(());
        }
        let capacity = admission.operation_capacity();
        if rows.len() > capacity.kv_max_entries {
            return Err(reject("document_batch_exceeds_import_budget"));
        }
        self.archive_write(admission, |db| {
            pending(db,id,scope,expected)?;
            if db.query_row("SELECT sealed FROM bm_archive_generations WHERE id=?1",[id],|r|r.get::<_,bool>(0)).map_err(sql)?{
                return Err(conflict())
            }
            let mut batch=Batch{db,id,room:staging_bytes.min(capacity.import_max_bytes).min(capacity.snapshot_max_bytes),
                blob_room:capacity.blob_max_bytes,capacity,counts:Counts::default()};
            for row in rows{
                match row{
                    ArchiveDataRow::Json(doc)=>batch.put_json(scope,subject,doc)?,
                    ArchiveDataRow::Blob(blob)=>batch.put_blob(blob)?,
                }
            }
            let n=batch.counts;
            db.execute("UPDATE bm_archive_generations SET json_count=json_count+?2,blob_count=blob_count+?3,
                blob_bytes=blob_bytes+?4,old_json=old_json+?5,old_blob=old_blob+?6,old_bytes=old_bytes+?7 WHERE id=?1",
                params![id,n.json,n.blobs,n.bytes,n.old_json,n.old_blobs,n.old_bytes]).map_err(sql)?;
            Ok(())
        })
    }

    pub(crate) fn seal_archive_documents(
        &self,
        id: i64,
        scope: &StoreScopedProjectionScope,
        expected: Stamp,
        counts: (u64, u64),
        policy: crate::store_internal::ArchiveDocumentPolicy,
        workspace: &Path,
        mut admission: impl FnMut() -> Result<StoreTransactionAdmission>,
    ) -> Result<(u64, u64)> {
        let capacity = admission()?.operation_capacity();
        let mut checked = super::target::Checked::default();
        let disclosure=self.visit_archive_documents_at(super::super::archive_documents::DocumentRevision::MountedTarget(&expected),scope,capacity,policy,workspace,&mut |row|{
            let edit=self.read_at_target_stamp(&expected,scope,|db|checked.inspect(db,id,scope,row,capacity.snapshot_max_bytes,matches!(policy,crate::store_internal::ArchiveDocumentPolicy::Public{..})))?;
            if let Some(edit)=edit{
                self.archive_write(&admission()?,|db|{
                    pending(db,id,scope,expected)?;
                    let changed=match edit{
                        super::target::TargetEdit::Withdraw{namespace,key}=>{
                            let rows=db.execute("UPDATE bm_kv_rows SET removed=?1 WHERE rowid=(SELECT rowid FROM bm_kv WHERE namespace=?2 AND key=?3) AND removed!=?1",params![id,namespace,key]).map_err(sql)?;
                            db.execute("UPDATE bm_archive_generations SET old_json=old_json+1 WHERE id=?1",[id]).map_err(sql)?;
                            rows
                        }
                        super::target::TargetEdit::PreserveRaw{namespace,key}=> db.execute(
                            "UPDATE bm_kv_rows SET value_json=(SELECT value_json FROM bm_kv WHERE namespace=?2 AND key=?3)
                             WHERE born=?1 AND namespace=?2 AND key=?3",params![id,namespace,key]).map_err(sql)?
                    };
                    if changed!=1{return Err(target_conflict())}
                    Ok(())
                })?;
            }
            Ok(())
        },&mut ||Ok(()))?;
        checked.complete(scope)?;
        let retained = if matches!(
            policy,
            crate::store_internal::ArchiveDocumentPolicy::Public { .. }
        ) {
            self.retain_undisclosed_archive_events(
                id,
                scope,
                expected,
                &disclosure,
                &mut admission,
            )?
        } else {
            0
        };
        super::target::validate_visual_rows(self, id, scope, expected, capacity)?;
        let seen = checked.seen;
        if checked.rebind {
            self.rebind_retained_archive_sources(id, scope, expected, &mut admission)?;
        }
        let derived = self.prepare_private_source_roots(id, scope, expected, &mut admission)?;
        let stored_json = counts
            .0
            .checked_add(derived)
            .ok_or_else(|| reject("document_count_overflow"))?;
        self.archive_write(&admission()?,|db|{
            pending(db,id,scope,expected)?;
            let updated=db.execute("UPDATE bm_archive_generations SET sealed=1 WHERE id=?1 AND json_count=?2 AND blob_count=?3 AND old_json=?4 AND old_blob=?5",
                params![id,i64::try_from(stored_json).map_err(|_|reject("document_count_overflow"))?,i64::try_from(counts.1).map_err(|_|reject("document_count_overflow"))?,seen.0,seen.1]).map_err(sql)?;
            if updated!=1{return Err(target_conflict())}
            Ok((stored_json,retained))
        })
    }

    pub(crate) fn publish_archive_documents(
        &self,
        id: i64,
        scope: &StoreScopedProjectionScope,
        expected: Stamp,
        counts: (u64, u64, u64),
        admission: &StoreTransactionAdmission,
    ) -> Result<crate::StoreScopedProjectionReplaceReport> {
        let inserted_json =
            usize::try_from(counts.0).map_err(|_| reject("document_count_overflow"))?;
        let inserted_events =
            usize::try_from(counts.2).map_err(|_| reject("event_count_overflow"))?;
        self.archive_write(admission,|db|{
            let deleted_json:usize=db.query_row("SELECT old_json FROM bm_archive_generations WHERE id=?1 AND sealed AND NOT published AND json_count=?2 AND blob_count=?3",
                params![id,i64::try_from(counts.0).map_err(|_|reject("document_count_overflow"))?,i64::try_from(counts.1).map_err(|_|reject("document_count_overflow"))?],|r| row_get_usize(r,0)).map_err(sql)?;
            let deleted_events=publish_events(db,scope,expected,id,counts.2,true)?;
            db.execute("UPDATE bm_archive_generations SET published=1 WHERE id=?1",[id]).map_err(sql)?;
            db.execute("UPDATE bm_store_root SET (json_rows,blob_rows,blob_bytes)=(SELECT bm_store_root.json_rows+g.json_count-g.old_json,
                bm_store_root.blob_rows+g.blob_count-g.old_blob,bm_store_root.blob_bytes+g.blob_bytes-g.old_bytes FROM bm_archive_generations g WHERE g.id=?1) WHERE singleton=1",
                [id]).map_err(sql)?;
            db.execute("INSERT INTO bm_archive_retired SELECT address,id FROM bm_archive_generations WHERE id=?1 ON CONFLICT DO NOTHING",[id]).map_err(sql)?;
            let manifest:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM bm_kv_rows WHERE born=?1 AND namespace=?2)",
                params![id,recall_index::CONVERSATION_RECALL_MANIFEST_NAMESPACE],|r|r.get(0)).map_err(sql)?;
            if manifest{
                let ns=transcript_query::TRANSCRIPT_QUERY_KEYRING_NAMESPACE;
                let key=transcript_query::keyring_key(&scope.memory_space_id);
                // A complete transcript restore installs a fresh target-local signing
                // incarnation, as does the ordinary governed scope replacement.
                let ring=transcript_cursor::fresh_keyring(&scope.memory_space_id,current_unix_secs())?;
                let raw=serde_json::to_string(&ring).map_err(|e|Error::config(STAGE,e.to_string()))?;
                db.execute(super::PUT_JSON,params![ns,key,raw]).map_err(sql)?;
            }
            // archive_write advances the physical generation after the callback.
            store_root::advance_logical(db)?;
            Ok(crate::StoreScopedProjectionReplaceReport{admission_report_id:admission.report_id().into(),inserted_json,deleted_json,inserted_events,deleted_events})
        })
    }
}
