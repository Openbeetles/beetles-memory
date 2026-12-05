//! Range scans for one physical archive owner. A page is admitted by both
//! count and bytes before any event body is copied to Rust.
use super::*;

const STAGE: &str = "store_scoped_projection";

fn exhausted() -> Error {
    Error::config_code(
        "store_scoped_projection_budget_exceeded",
        "scoped_events_exceed_operation_budget",
    )
}
fn sql(error: rusqlite::Error) -> Error {
    map_transaction_error(STAGE, error)
}

pub(super) struct EventPage {
    pub(super) events: Vec<MemoryStoreEvent>,
    pub(super) next: Option<i64>,
}

pub(super) fn read_scope_events(
    db: &Connection,
    scope: &crate::StoreScopedProjectionScope,
    capacity: StoreCapacityBudget,
    used_bytes: usize,
) -> Result<Vec<MemoryStoreEvent>> {
    let remaining = capacity
        .snapshot_max_bytes
        .checked_sub(used_bytes)
        .ok_or_else(exhausted)?;
    let page = read_page(
        db,
        scope,
        capacity,
        0,
        capacity.event_log_max_items,
        remaining,
        remaining,
    )?;
    if page.next.is_some() {
        return Err(exhausted());
    }
    Ok(page.events)
}

pub(super) fn read_page(
    db: &Connection,
    scope: &crate::StoreScopedProjectionScope,
    capacity: StoreCapacityBudget,
    after: i64,
    limit: usize,
    byte_limit: usize,
    single_limit: usize,
) -> Result<EventPage> {
    let owner = scope.mounted_subject_id();
    let kind = if owner.is_some() {
        "subject"
    } else {
        "shared_program"
    };
    let mut index = db
        .prepare_cached(
            "SELECT sequence,octet_length(event_json),octet_length(event_id)
        FROM bm_scoped_events WHERE space=?1 AND owner_kind=?2 AND owner=?3 AND sequence>?4
        AND (?2='shared_program' OR subject=?3) ORDER BY sequence LIMIT ?5",
        )
        .map_err(sql)?;
    let mut records = index
        .query(params![
            scope.memory_space_id,
            kind,
            owner.unwrap_or(""),
            after,
            i64::try_from(limit.saturating_add(1)).unwrap_or(i64::MAX)
        ])
        .map_err(sql)?;
    let mut load = db
        .prepare_cached("SELECT event_id,event_json FROM bm_event_log WHERE sequence=?1")
        .map_err(sql)?;
    let mut events = Vec::new();
    let mut remaining = byte_limit;
    let mut last = after;
    while let Some(row) = records.next().map_err(sql)? {
        let length = row_get_usize(row, 1).map_err(sql)?;
        // An individually admitted large event is delivered on its own page.
        if events.is_empty() && length > remaining && length <= single_limit {
            remaining = length;
        }
        if events.len() == limit || length > remaining {
            if events.is_empty() {
                return Err(exhausted());
            }
            return Ok(EventPage {
                events,
                next: Some(last),
            });
        }
        if row_get_usize(row, 2).map_err(sql)? > length {
            return Err(Error::config_code(STAGE, "invalid_event_id_length"));
        }
        last = row.get(0).map_err(sql)?;
        let mut selected = load.query([last]).map_err(sql)?;
        let record = selected
            .next()
            .map_err(sql)?
            .ok_or_else(|| Error::config_code(STAGE, "missing_event"))?;
        let text = |index| {
            record
                .get_ref(index)
                .map_err(sql)?
                .as_str()
                .map_err(|e| Error::storage(STAGE, e))
        };
        let event = decode_current_event(text(1)?, STAGE)?;
        crate::store_internal::enforce_event_key_budget(capacity, &event, STAGE)?;
        if event.event_id != text(0)?
            || !crate::store_internal::transaction::event_matches_scoped_projection(&event, scope)
        {
            return Err(Error::config_code(STAGE, "event_scope_or_id_mismatch"));
        }
        remaining -= length;
        events.push(event);
    }
    Ok(EventPage { events, next: None })
}

/// The stamp belongs to this mounted connection. Each page obtains its own
/// short read transaction. No SQLite lock spans writes to the archive file.
impl SqliteStoreEngine {
    pub(crate) fn archive_stamp(&self) -> Result<([u8; 16], u64)> {
        let connection = self
            .connection
            .lock()
            .map_err(|e| Error::config(STAGE, e.to_string()))?;
        archive_publication::stamp(&connection)
    }

    pub(crate) fn archive_target_stamp(
        &self,
        scope: &crate::StoreScopedProjectionScope,
    ) -> Result<([u8; 16], u64)> {
        let db = self
            .connection
            .lock()
            .map_err(|e| Error::config(STAGE, e.to_string()))?;
        archive_publication::target_stamp(&db, scope)
    }

    pub(super) fn read_at_target_stamp<T>(
        &self,
        expected: &([u8; 16], u64),
        scope: &crate::StoreScopedProjectionScope,
        read: impl FnOnce(&Connection) -> Result<T>,
    ) -> Result<T> {
        let mut db = self
            .connection
            .lock()
            .map_err(|e| Error::config(STAGE, e.to_string()))?;
        let tx = db.transaction().map_err(sql)?;
        if archive_publication::target_stamp(&tx, scope)? != *expected {
            return Err(Error::conflict(
                STAGE,
                "archive target changed during scope verification",
            ));
        }
        read(&tx)
    }

    pub(super) fn read_at_stamp<T>(
        &self,
        expected: &([u8; 16], u64),
        read: impl FnOnce(&Connection) -> Result<T>,
    ) -> Result<T> {
        let mut connection = self
            .connection
            .lock()
            .map_err(|e| Error::config(STAGE, e.to_string()))?;
        let tx = connection.transaction().map_err(sql)?;
        if archive_publication::stamp(&tx)? != *expected {
            return Err(Error::conflict(
                "memory_space_archive_stream",
                "source changed before archive publication",
            ));
        }
        read(&tx)
    }

    pub(crate) fn archive_event_page(
        &self,
        stamp: &([u8; 16], u64),
        scope: &crate::StoreScopedProjectionScope,
        capacity: StoreCapacityBudget,
        after: i64,
        byte_limit: usize,
    ) -> Result<(Vec<MemoryStoreEvent>, Option<i64>)> {
        self.read_at_stamp(stamp, |db| {
            let page = read_page(
                db,
                scope,
                capacity,
                after,
                128.min(capacity.event_log_max_items),
                byte_limit,
                capacity.snapshot_max_bytes.min(capacity.export_max_bytes),
            )?;
            Ok((page.events, page.next))
        })
    }

    pub(crate) fn publish_archive_at_stamp(
        &self,
        stamp: &([u8; 16], u64),
        publish: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        self.read_at_stamp(stamp, |_| publish())
    }
}
