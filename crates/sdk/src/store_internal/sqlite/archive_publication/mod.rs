//! Hidden archive batches, committed into the mounted SQLite database under its
//! ordinary VFS write fence. Only the published owner generation is readable.
use super::*;
use crate::StoreScopedProjectionScope;

mod document_schema;
#[cfg(not(feature = "target-esp"))]
mod documents;
mod inventory;
#[cfg(not(feature = "target-esp"))]
mod public;
#[cfg(not(feature = "target-esp"))]
mod rebind;
mod reclaim;
pub(super) fn verify_inventory(db: &Connection) -> rusqlite::Result<bool> {
    inventory::valid(db)
}
mod schema;
#[cfg(not(feature = "target-esp"))]
mod source_roots;
#[cfg(not(feature = "target-esp"))]
mod target;
pub(super) use document_schema::{visible, PUT_BLOB, PUT_JSON};
#[cfg(all(test, feature = "nonproduction-replay-harness"))]
mod tests;

pub(super) use schema::install as install_schema;
const STAGE: &str = "memory_space_archive_stream";
type Stamp = ([u8; 16], u64);

fn sql(error: rusqlite::Error) -> Error {
    map_transaction_error(STAGE, error)
}

fn conflict() -> Error {
    Error::conflict(STAGE, "archive target or pending generation changed")
}

pub(super) fn stamp(db: &Connection) -> Result<Stamp> {
    db.query_row(
        "SELECT r.store_id,c.source_revision FROM bm_store_root r,bm_archive_clock c
         WHERE r.singleton=1 AND c.singleton=1",
        [],
        |r| Ok((r.get(0)?, r.get::<_, i64>(1)? as u64)),
    )
    .map_err(sql)
}

pub(super) fn target_stamp(db: &Connection, scope: &StoreScopedProjectionScope) -> Result<Stamp> {
    let audit = crate::StoreEventScope::system(
        bm_core::runtime::RuntimeLifecycleOperation::Replay.as_str(),
    );
    if scope.memory_space_id == audit.memory_space_id
        && scope.physical_owning_scope == audit.physical_owning_scope
    {
        return stamp(db);
    }
    db.query_row("SELECT r.store_id,c.logical_revision FROM bm_store_root r,bm_archive_clock c WHERE r.singleton=1 AND c.singleton=1",
        [], |r| Ok((r.get(0)?,r.get::<_,i64>(1)? as u64)) ).map_err(sql)
}

/// A direct Runtime replay records only its system-owned observation. An
/// archive still conflicts if the new ID is also present in a hidden batch.
pub(super) fn observational_append(
    db: &Connection,
    mutations: &[StoreEngineMutation],
) -> Result<bool> {
    let replay = bm_core::runtime::RuntimeLifecycleOperation::Replay.as_str();
    let scope = crate::StoreEventScope::system(replay);
    for mutation in mutations {
        let StoreEngineMutation::AppendEvent { event } = mutation else {
            return Ok(false);
        };
        if event.kind != crate::MemoryStoreEventKind::RuntimeLifecycle
            || event.scope != scope
            || event.plane != "runtime_lifecycle"
            || event.record_key != replay
            || event.payload.get("operation").map(String::as_str) != Some(replay)
            || event.payload.get("runtime_operation").map(String::as_str) != Some(replay)
        {
            return Ok(false);
        }
        let collision:bool=db.prepare_cached("SELECT EXISTS(SELECT 1 FROM bm_event_rows e JOIN bm_archive_owners h ON h.pending=e.generation
            WHERE e.event_id=?1)").map_err(sql)?.query_row([&event.event_id],|r|r.get(0)).map_err(sql)?;
        if collision {
            return Ok(false);
        }
    }
    Ok(!mutations.is_empty())
}

fn address(db: &Connection, scope: &StoreScopedProjectionScope) -> Result<String> {
    let subject = scope.mounted_subject_id().unwrap_or("");
    let kind = if scope.mounted_subject_id().is_some() {
        "subject"
    } else {
        "shared_program"
    };
    db.query_row(
        "SELECT json_array(?1,?2,?3,?3)",
        params![scope.memory_space_id, kind, subject],
        |r| r.get(0),
    )
    .map_err(sql)
}

struct Pending {
    address: String,
    events: i64,
}

fn pending(
    db: &Connection,
    id: i64,
    scope: &StoreScopedProjectionScope,
    expected: Stamp,
) -> Result<Pending> {
    if target_stamp(db, scope)? != expected {
        return Err(conflict());
    }
    let owner = address(db, scope)?;
    db.query_row(
        "SELECT g.address,g.event_count FROM bm_archive_generations g
        JOIN bm_archive_owners h ON h.address=g.address AND h.pending=g.id
        WHERE g.id=?1 AND g.address=?2 AND g.expected_revision=?3",
        params![id, owner, expected.1 as i64],
        |r| {
            Ok(Pending {
                address: r.get(0)?,
                events: r.get(1)?,
            })
        },
    )
    .optional()
    .map_err(sql)?
    .ok_or_else(conflict)
}

impl SqliteStoreEngine {
    fn archive_write<T>(
        &self,
        admission: &StoreTransactionAdmission,
        f: impl FnOnce(&Connection) -> Result<T>,
    ) -> Result<T> {
        self.archive_write_if(admission, |db| f(db).map(Some))?
            .ok_or_else(conflict)
    }

    fn archive_write_if<T>(
        &self,
        admission: &StoreTransactionAdmission,
        f: impl FnOnce(&Connection) -> Result<Option<T>>,
    ) -> Result<Option<T>> {
        let db = self
            .connection
            .lock()
            .map_err(|e| Error::config(STAGE, e.to_string()))?;
        let mut tx = disk_capacity::WriteFence::new(&db)?.begin(sql)?;
        admission.validate_inside_engine_fence(self.capacity, &self.admission_authority)?;
        crate::store_internal::platform::subject_authority::validate_live_authority(
            admission,
            |ns, key| {
                super::cell::json(
                    &tx,
                    ns,
                    key,
                    admission.operation_capacity().snapshot_max_bytes,
                    STAGE,
                )
            },
        )?;
        tx.reserve(|bytes, unit| admission.sqlite_growth_budget(bytes, unit))?;
        let Some(result) = f(&tx)? else {
            return Ok(None);
        };
        // Even hidden batches authenticate their rollback journal with page 2.
        store_root::advance_physical(&tx)?;
        tx.commit(sql)?;
        Ok(Some(result))
    }

    pub(crate) fn begin_archive_publication(
        &self,
        scope: &StoreScopedProjectionScope,
        expected: Stamp,
        admission: &StoreTransactionAdmission,
    ) -> Result<i64> {
        self.archive_write(admission, |db| {
            if target_stamp(db,scope)? != expected {return Err(conflict());}
            let owner=address(db,scope)?;
            reclaim::retire_stale(db)?;
            if db.query_row("SELECT EXISTS(SELECT 1 FROM bm_archive_owners WHERE pending IS NOT NULL AND address!=?1)",[&owner],|r|r.get::<_,bool>(0)).map_err(sql)? {
                return Err(conflict());
            }
            db.execute("INSERT INTO bm_archive_owners(address) VALUES(?1) ON CONFLICT DO NOTHING",[&owner]).map_err(sql)?;
            db.execute("INSERT INTO bm_archive_retired(address,generation)
                SELECT address,pending FROM bm_archive_owners WHERE address=?1 AND pending IS NOT NULL
                ON CONFLICT DO NOTHING",[&owner]).map_err(sql)?;
            let id=db.query_row("INSERT INTO bm_archive_generations(address,expected_revision) VALUES(?1,?2) RETURNING id",params![owner,expected.1 as i64], |r|r.get::<_,i64>(0)).map_err(sql)?;
            db.execute("UPDATE bm_archive_owners SET pending=?1 WHERE address=?2",params![id,owner]).map_err(sql)?;
            Ok(id)
        })
    }

    pub(crate) fn stage_archive_events(
        &self,
        id: i64,
        scope: &StoreScopedProjectionScope,
        expected: Stamp,
        events: &[MemoryStoreEvent],
        admission: &StoreTransactionAdmission,
    ) -> Result<()> {
        if events.is_empty() {
            return Ok(());
        }
        let cap = admission.operation_capacity();
        if events.len() > cap.event_log_max_items {
            return Err(store_budget_error(
                "archive event batch exceeds its row budget",
            ));
        }
        self.archive_write(admission,|db| {
            let record=pending(db,id,scope,expected)?;
            let mut size=0usize;
            let mut ordinal=record.events;
            let n=i64::try_from(events.len()).map_err(|_|Error::config_code(STAGE,"event_sequence_overflow"))?;
            let mut sequence:i64=db.query_row("UPDATE bm_archive_clock SET event_high=event_high+?1 WHERE singleton=1 AND event_high<=9223372036854775807-?1
                RETURNING event_high-?1",[n],|r|r.get(0)).map_err(sql)?;
            let mut collision=db.prepare_cached("SELECT EXISTS(SELECT 1 FROM bm_event_rows e
                JOIN bm_archive_owners h ON h.address=e.address AND (h.generation=e.generation OR e.generation=-1)
                WHERE e.event_id=?1 AND (e.address!=?2 OR e.generation=-1))").map_err(sql)?;
            let mut append=db.prepare_cached("INSERT INTO bm_event_rows(address,generation,sequence,event_id,event_json)
                   VALUES(?1,?2,?3,?4,?5)").map_err(sql)?;
            for event in events {
                event.validate_current_schema(STAGE)?;
                if !crate::store_internal::transaction::event_matches_scoped_projection(event,scope) || crate::store_internal::engine::event_is_protected_owner(event) {
                    return Err(Error::config_code(STAGE,"event_outside_archive_scope"));
                }
                size=size.checked_add(crate::store_internal::transaction::serialized_len(event)?).filter(|n| *n<=cap.import_max_bytes.min(cap.snapshot_max_bytes))
                    .ok_or_else(||store_budget_error("archive event batch exceeds its byte budget"))?;
                let raw=serialize_event(event)?;
                if collision.query_row(params![event.event_id,record.address], |r| r.get::<_,bool>(0)).map_err(sql)? {
                    return Err(Error::conflict(STAGE,"archive event ID is already owned outside the target scope"));
                }
                ordinal=ordinal.checked_add(1).ok_or_else(||Error::config_code(STAGE,"event_sequence_overflow"))?;
                sequence+=1;
                append.execute(params![record.address,id,sequence,event.event_id,raw]).map_err(sql)?;
            }
            db.execute("UPDATE bm_archive_generations SET event_count=?2 WHERE id=?1",params![id,ordinal]).map_err(sql)?;
            Ok(())
        })
    }

    pub(crate) fn discard_archive_publication(
        &self,
        id: i64,
        scope: &StoreScopedProjectionScope,
        expected: Stamp,
        admission: &StoreTransactionAdmission,
    ) -> Result<()> {
        self.archive_write_if(admission, |db| {
            if stamp(db)?.0 != expected.0 {
                return Err(conflict());
            }
            let owner = address(db, scope)?;
            let removed = db
                .execute(
                    "UPDATE bm_archive_owners SET pending=NULL WHERE address=?1 AND pending=?2",
                    params![owner, id],
                )
                .map_err(sql)?;
            if removed == 1 {
                db.execute(
                    "INSERT INTO bm_archive_retired VALUES(?1,?2) ON CONFLICT DO NOTHING",
                    params![owner, id],
                )
                .map_err(sql)?;
            }
            Ok((removed == 1).then_some(()))
        })?;
        self.reclaim_archive_publications(admission).map(|_| ())
    }
}

/// The expected clock and batch have been checked inside the same SQLite write
/// transaction as the document post-image. Appended derived events follow it.
pub(super) fn publish_events(
    db: &Connection,
    scope: &StoreScopedProjectionScope,
    expected: Stamp,
    id: i64,
    expected_count: u64,
    documents: bool,
) -> Result<usize> {
    let record = pending(db, id, scope, expected)?;
    if !documents && db.query_row("SELECT json_count>0 OR blob_count>0 OR sealed FROM bm_archive_generations WHERE id=?1",[id],|r|r.get::<_,bool>(0)).map_err(sql)? {
        return Err(Error::config_code(STAGE,"unsealed_document_segment"));
    }
    if record.events as u64 != expected_count {
        return Err(Error::config_code(STAGE, "incomplete_event_segment"));
    }
    let (old, count): (i64, i64) = db
        .query_row(
            "SELECT generation,event_count FROM bm_archive_owners WHERE address=?1",
            [&record.address],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(sql)?;
    db.execute(
        "INSERT INTO bm_archive_retired VALUES(?1,?2) ON CONFLICT DO NOTHING",
        params![record.address, old],
    )
    .map_err(sql)?;
    db.execute(
        "UPDATE bm_archive_owners SET generation=?1,pending=NULL,event_count=?2 WHERE address=?3",
        params![id, record.events, record.address],
    )
    .map_err(sql)?;
    db.execute(
        "UPDATE bm_store_root SET event_rows=event_rows-?1+?2 WHERE singleton=1",
        params![count, record.events],
    )
    .map_err(sql)?;
    usize::try_from(count).map_err(|_| Error::config_code(STAGE, "event_count_overflow"))
}
