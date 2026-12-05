use super::*;

/// The workspace is private to this archive. It contains no tables in the
/// source database and is discarded even when a callback cancels the export.
pub(super) struct Work {
    db: Connection,
    _file: ScratchFile,
}
struct ScratchFile(PathBuf);

impl Drop for ScratchFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

impl Work {
    pub(super) fn new(directory: &Path) -> Result<Self> {
        let mut nonce = [0; 16];
        getrandom::fill(&mut nonce).map_err(|_| invalid("random_unavailable"))?;
        let path = directory.join(format!(
            "documents-{:032x}.sqlite",
            u128::from_be_bytes(nonce)
        ));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        drop(options.open(&path).map_err(|e| Error::io(STAGE, e))?);
        let file = ScratchFile(path);
        let db =
            Connection::open_with_flags(&file.0, OpenFlags::SQLITE_OPEN_READ_WRITE).map_err(sql)?;
        // Fields drop in declaration order, closing SQLite before unlink on Windows.
        let work = Self { db, _file: file };
        work.refresh_volume_limit()?;
        work.db.execute_batch(
            "PRAGMA journal_mode=OFF; PRAGMA synchronous=OFF; PRAGMA cache_size=-1024;
             CREATE TABLE todo(id INTEGER PRIMARY KEY, ns TEXT NOT NULL, key TEXT NOT NULL,
                UNIQUE(ns,key));
             CREATE TABLE bm_kv(namespace TEXT NOT NULL,key TEXT NOT NULL,value_json TEXT NOT NULL,
                PRIMARY KEY(namespace,key)) WITHOUT ROWID;
             CREATE TABLE bm_blob(namespace TEXT NOT NULL,key TEXT NOT NULL,value_blob BLOB NOT NULL,
                PRIMARY KEY(namespace,key)) WITHOUT ROWID;
             CREATE TABLE page_ranges(id INTEGER PRIMARY KEY,head_key TEXT NOT NULL UNIQUE,
                next_page INTEGER NOT NULL,end_page INTEGER NOT NULL);
             CREATE TABLE catalog_totals(key TEXT PRIMARY KEY, entries INTEGER,active INTEGER,
                archived INTEGER,owner_active INTEGER,owner_archived INTEGER) WITHOUT ROWID;
             CREATE TABLE omitted(namespace TEXT,key TEXT,PRIMARY KEY(namespace,key)) WITHOUT ROWID;
             CREATE TABLE visual_members(namespace TEXT,key TEXT,PRIMARY KEY(namespace,key)) WITHOUT ROWID;"
        ).map_err(sql)?;
        Ok(work)
    }
    pub(super) fn refresh_volume_limit(&self) -> Result<()> {
        let (room, unit) = crate::store_internal::archive_volume::allowance(
            self._file
                .0
                .parent()
                .ok_or_else(|| invalid("archive_directory_required"))?,
        )
        .map_err(|e| Error::io(STAGE, e))?;
        let size: u32 = self
            .db
            .pragma_query_value(None, "page_size", |r| r.get(0))
            .map_err(sql)?;
        let pages: u32 = self
            .db
            .pragma_query_value(None, "page_count", |r| r.get(0))
            .map_err(sql)?;
        let limit = u64::from(pages)
            .saturating_add(room / unit * unit / u64::from(size))
            .min(u64::from(u32::MAX - 1));
        if limit == 0 {
            return Err(invalid("archive_volume_reserve_reached"));
        }
        self.db
            .pragma_update(None, "max_page_count", limit as i64)
            .map_err(sql)
    }
    pub(super) fn db(&self) -> &Connection {
        &self.db
    }
    pub(super) fn add(&self, ns: &str, key: &str) -> Result<()> {
        self.db
            .prepare_cached("INSERT INTO todo(ns,key) VALUES(?1,?2) ON CONFLICT(ns,key) DO NOTHING")
            .and_then(|mut s| s.execute(params![ns, key]))
            .map_err(sql)?;
        Ok(())
    }
    pub(super) fn pending(&self, after: i64, limit: usize) -> Result<Vec<(i64, String, String)>> {
        let mut stmt = self
            .db
            .prepare_cached("SELECT id,ns,key FROM todo WHERE id>?1 ORDER BY id LIMIT ?2")
            .map_err(sql)?;
        let rows = stmt
            .query_map(params![after, limit as i64], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .map_err(sql)?;
        rows.collect::<rusqlite::Result<_>>().map_err(sql)
    }
    pub(super) fn put(&self, ns: &str, key: &str, value: &Value) -> Result<()> {
        let raw = serde_json::to_string(value).map_err(json)?;
        self.db
            .prepare_cached(
                "INSERT INTO bm_kv(namespace,key,value_json) VALUES(?1,?2,?3)
            ON CONFLICT(namespace,key) DO UPDATE SET value_json=excluded.value_json",
            )
            .and_then(|mut s| s.execute(params![ns, key, raw]))
            .map_err(sql)?;
        Ok(())
    }
    pub(super) fn remove(&self, ns: &str, key: &str) -> Result<()> {
        self.db
            .prepare_cached("DELETE FROM bm_kv WHERE namespace=?1 AND key=?2")
            .and_then(|mut s| s.execute(params![ns, key]))
            .map_err(sql)?;
        Ok(())
    }
    pub(super) fn get(
        &self,
        ns: &str,
        key: &str,
        capacity: StoreCapacityBudget,
    ) -> Result<Option<Value>> {
        cell::json(&self.db, ns, key, capacity.snapshot_max_bytes, STAGE)
    }
    pub(super) fn keys(&self, ns: &str, after: &str, limit: usize) -> Result<Vec<String>> {
        let mut stmt = self
            .db
            .prepare_cached(
                "SELECT key FROM bm_kv WHERE namespace=?1 AND key>?2 ORDER BY key LIMIT ?3",
            )
            .map_err(sql)?;
        let rows = stmt
            .query_map(params![ns, after, limit as i64], |r| r.get(0))
            .map_err(sql)?;
        rows.collect::<rusqlite::Result<_>>().map_err(sql)
    }
    pub(super) fn each_key(
        &self,
        ns: &str,
        capacity: StoreCapacityBudget,
        checkpoint: &mut dyn FnMut() -> Result<()>,
        mut visit: impl FnMut(&str, Value) -> Result<()>,
    ) -> Result<()> {
        let mut after = String::new();
        loop {
            let keys = self.keys(ns, &after, page_size(capacity))?;
            if keys.is_empty() {
                return Ok(());
            }
            for key in &keys {
                let value = self
                    .get(ns, key, capacity)?
                    .ok_or_else(|| invalid("staged_document_missing"))?;
                visit(key, value)?;
            }
            after = keys.last().unwrap().clone();
            checkpoint()?;
        }
    }
}
