//! Full consistency checks are an explicit maintenance operation. Clean open
//! reads just the authenticated root and its two revision counters.
use super::*;

/// Event generation -1 is protected. Zero can only retire after a first
/// publication. An active document generation may have a normalization ticket,
/// but pending work is never reclaimable. The same predicate is used inside
/// the writer and for offline verification.
pub(super) fn retirement_valid(db: &Connection) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT NOT EXISTS (
            SELECT 1 FROM bm_archive_retired r
            LEFT JOIN bm_archive_owners h ON h.address=r.address
            LEFT JOIN bm_archive_generations g ON g.id=r.generation AND g.address=r.address
            WHERE typeof(r.generation)!='integer' OR r.generation<0
               OR h.address IS NULL OR h.generation<0 OR h.pending IS r.generation
               OR (r.generation=0 AND h.generation=0)
               OR (r.generation>0 AND (g.id IS NULL OR
                   (h.generation=g.id AND (g.published!=1 OR g.sealed!=1))))
        ) AND NOT EXISTS (
            SELECT 1 FROM bm_archive_owners h
            LEFT JOIN bm_archive_generations g ON g.id=h.pending AND g.address=h.address
            WHERE h.pending IS NOT NULL AND (
                h.pending<=0 OR h.pending=h.generation OR g.id IS NULL OR g.published!=0)
        )",
        [],
        |row| row.get(0),
    )
}

pub(super) fn valid(db: &Connection) -> rusqlite::Result<bool> {
    if !retirement_valid(db)? {
        return Ok(false);
    }
    let broken:bool=db.query_row("SELECT
        EXISTS(SELECT 1 FROM bm_archive_owners h WHERE
             (h.generation!=0 AND NOT EXISTS(SELECT 1 FROM bm_archive_generations g WHERE g.id=h.generation AND g.address=h.address)) OR
             (h.pending IS NOT NULL AND NOT EXISTS(SELECT 1 FROM bm_archive_generations g WHERE g.id=h.pending AND g.address=h.address AND NOT g.published))
             OR h.event_count!=(SELECT count(*) FROM bm_event_rows e WHERE e.address=h.address AND e.generation=h.generation))
        OR EXISTS(SELECT 1 FROM bm_archive_generations g LEFT JOIN bm_archive_owners h ON h.address=g.address
             WHERE h.address IS NULL OR NOT (h.generation=g.id OR h.pending IS g.id OR EXISTS(
                 SELECT 1 FROM bm_archive_retired r WHERE r.generation=g.id AND r.address=g.address)))
        OR EXISTS(SELECT 1 FROM bm_event_rows e WHERE
             (e.generation>0 AND NOT EXISTS(SELECT 1 FROM bm_archive_generations g WHERE g.id=e.generation AND g.address=e.address))
             OR (e.generation<=0 AND (e.generation < -1 OR NOT EXISTS(SELECT 1 FROM bm_archive_owners h WHERE h.address=e.address)))
             OR e.sequence>(SELECT event_high FROM bm_archive_clock))
        OR EXISTS(SELECT 1 FROM bm_event_log GROUP BY event_id HAVING count(*)!=1)
        OR EXISTS(SELECT 1 FROM bm_event_log GROUP BY sequence HAVING count(*)!=1)",[],|r|r.get(0))?;
    if broken {
        return Ok(false);
    }
    for table in ["bm_kv", "bm_blob"] {
        let query=format!("SELECT EXISTS(SELECT 1 FROM {table}_rows c WHERE (c.born>0 AND
            NOT EXISTS(SELECT 1 FROM bm_archive_generations g WHERE g.id=c.born)) OR (c.removed>0 AND
            NOT EXISTS(SELECT 1 FROM bm_archive_generations g WHERE g.id=c.removed)) OR (c.born>0 AND c.removed=c.born))
            OR EXISTS(SELECT 1 FROM {table} GROUP BY namespace,key HAVING count(*)!=1)");
        if db.query_row(&query, [], |r| r.get::<_, bool>(0))? {
            return Ok(false);
        }
    }
    Ok(true)
}
