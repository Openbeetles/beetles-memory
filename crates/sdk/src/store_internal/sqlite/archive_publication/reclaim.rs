//! Normalize at most one batch of obsolete rows. A reader pinned before the
//! publication keeps SQLite's original snapshot for the duration of its read.
use super::*;

const LIMIT: i64 = 128;
const STALE:&str="SELECT h.address,g.id FROM bm_archive_owners h JOIN bm_archive_generations g ON g.id=h.pending
    CROSS JOIN bm_archive_clock c WHERE h.pending IS NOT NULL AND c.singleton=1 AND g.expected_revision <
    CASE WHEN h.space='system' AND h.owner_kind='subject' AND h.owner='system' AND h.subject='system'
         THEN c.source_revision ELSE c.logical_revision END LIMIT 1";

pub(super) fn retire_stale(db: &Connection) -> Result<bool> {
    if !inventory::retirement_valid(db).map_err(sql)? {
        return Err(Error::config_code(STAGE, "invalid_archive_retirement"));
    }
    let stale: Option<(String, i64)> = db
        .query_row(STALE, [], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()
        .map_err(sql)?;
    if let Some((address, id)) = stale {
        db.execute(
            "UPDATE bm_archive_owners SET pending=NULL WHERE address=?1 AND pending=?2",
            params![address, id],
        )
        .map_err(sql)?;
        db.execute(
            "INSERT INTO bm_archive_retired VALUES(?1,?2) ON CONFLICT DO NOTHING",
            params![address, id],
        )
        .map_err(sql)?;
        return Ok(true);
    }
    Ok(false)
}

struct Work {
    rows: usize,
    bytes: usize,
    first: bool,
    deleted: u64,
}

impl Work {
    fn apply(
        &mut self,
        db: &Connection,
        select: &str,
        bind: &[&dyn rusqlite::ToSql],
        mutation: &str,
        deleting: bool,
    ) -> Result<bool> {
        let mut statement = db.prepare_cached(select).map_err(sql)?;
        let mut rows = statement.query(bind).map_err(sql)?;
        let mut ids = Vec::new();
        let mut more = false;
        while let Some(row) = rows.next().map_err(sql)? {
            let size = row_get_usize(row, 1).map_err(sql)?;
            if self.rows == 0 || size > self.bytes {
                if self.first && size > self.bytes {
                    return Err(store_budget_error(
                        "retired archive row exceeds the reclamation working set",
                    ));
                }
                more = true;
                break;
            }
            ids.push(row.get::<_, i64>(0).map_err(sql)?);
            self.rows -= 1;
            self.bytes -= size;
            self.first = false;
        }
        drop(rows);
        drop(statement);
        let mut write = db.prepare_cached(mutation).map_err(sql)?;
        for id in ids {
            let changed = write.execute([id]).map_err(sql)?;
            if changed != 1 {
                return Err(conflict());
            }
            if deleting {
                self.deleted += 1;
            }
        }
        Ok(more || self.rows == 0)
    }
}

impl SqliteStoreEngine {
    pub(crate) fn reclaim_archive_publications(
        &self,
        admission: &StoreTransactionAdmission,
    ) -> Result<bool> {
        self.reclaim_archive_batch(admission)
            .map(|batch| batch.is_some())
    }

    /// Counts retired data rows, not metadata, updates or transaction batches.
    pub(in super::super) fn reclaim_archive_batch(
        &self,
        admission: &StoreTransactionAdmission,
    ) -> Result<Option<u64>> {
        {
            let db = self
                .connection
                .lock()
                .map_err(|e| Error::config(STAGE, e.to_string()))?;
            let retired = db
                .query_row("SELECT EXISTS(SELECT 1 FROM bm_archive_retired)", [], |r| {
                    r.get::<_, bool>(0)
                })
                .map_err(sql)?;
            if !retired
                && db
                    .query_row(STALE, [], |_| Ok(()))
                    .optional()
                    .map_err(sql)?
                    .is_none()
            {
                return Ok(None);
            }
        }
        let capacity = admission.operation_capacity();
        self.archive_write_if(admission,|db|{
            let stale=retire_stale(db)?;
            let item:Option<(String,i64,bool,bool)>=db.query_row("SELECT r.address,r.generation,coalesce(g.published,0),
                h.generation=r.generation FROM bm_archive_retired r JOIN bm_archive_owners h ON h.address=r.address
                LEFT JOIN bm_archive_generations g ON g.id=r.generation LIMIT 1",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional().map_err(sql)?;
            let Some((owner,id,published,active))=item else{return Ok(stale.then_some(0))};
            let mut work=Work{rows:(LIMIT as usize).min(capacity.kv_max_entries),bytes:capacity.snapshot_max_bytes.min(capacity.import_max_bytes),first:true,deleted:0};
            if work.rows==0{return Err(store_budget_error("archive reclamation has no row budget"))}
            if id!=0{
                for (table,payload) in [("bm_kv_rows","value_json"),("bm_blob_rows","value_blob")]{
                    for (field,remove) in [("removed",published),("born",!published)]{
                        let op=if remove{format!("DELETE FROM {table}")}else{format!("UPDATE {table} SET {field}=0")};
                        let cap=i64::try_from(work.rows+1).unwrap_or(LIMIT+1);
                        let select=format!("SELECT rowid,octet_length({payload}) FROM {table} WHERE {field}=?1 AND {field}>0 LIMIT ?2");
                        if work.apply(db,&select,&[&id,&cap],&format!("{op} WHERE rowid=?1"),remove)?{return Ok(Some(work.deleted))}
                    }
                }
            }
            if !active {
                let cap=i64::try_from(work.rows+1).unwrap_or(LIMIT+1);
                if work.apply(db,"SELECT physical_id,octet_length(event_json) FROM bm_event_rows WHERE address=?1 AND generation=?2 LIMIT ?3",
                    &[&owner,&id,&cap],"DELETE FROM bm_event_rows WHERE physical_id=?1",true)?{return Ok(Some(work.deleted))}
                db.execute("DELETE FROM bm_archive_generations WHERE address=?1 AND id=?2",params![owner,id]).map_err(sql)?;
            }
            db.execute("DELETE FROM bm_archive_retired WHERE address=?1 AND generation=?2",params![owner,id]).map_err(sql)?;
            Ok(Some(work.deleted))
        })
    }
}
