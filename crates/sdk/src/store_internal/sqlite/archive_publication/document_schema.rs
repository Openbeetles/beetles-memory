//! Rows keep the durable identity used by native indexes. A scope publication
//! makes both halves of a replacement visible with one write to its generation.
use super::*;

pub(in super::super) const PUT_JSON: &str = "INSERT INTO bm_kv_rows(rowid,namespace,key,value_json)
    VALUES((SELECT rowid FROM bm_kv WHERE namespace=?1 AND key=?2),?1,?2,?3)
    ON CONFLICT(rowid) DO UPDATE SET value_json=excluded.value_json";
pub(in super::super) const PUT_BLOB: &str =
    "INSERT INTO bm_blob_rows(rowid,namespace,key,value_blob)
    VALUES((SELECT rowid FROM bm_blob WHERE namespace=?1 AND key=?2),?1,?2,?3)
    ON CONFLICT(rowid) DO UPDATE SET value_blob=excluded.value_blob";

pub(in super::super) fn visible(row: &str) -> String {
    format!("(({row}.born=0 OR EXISTS(SELECT 1 FROM bm_archive_generations g WHERE g.id={row}.born AND g.published))
        AND ({row}.removed=0 OR NOT EXISTS(SELECT 1 FROM bm_archive_generations g WHERE g.id={row}.removed AND g.published)))")
}

pub(in super::super) fn install(db: &Connection) -> rusqlite::Result<()> {
    for (name, payload, ty, before, after, update) in [
        (
            "bm_kv",
            "value_json",
            "TEXT",
            "json_rows=json_rows+1",
            "json_rows=json_rows-1",
            "",
        ),
        (
            "bm_blob",
            "value_blob",
            "BLOB",
            "blob_rows=blob_rows+1,blob_bytes=blob_bytes+length(NEW.value_blob)",
            "blob_rows=blob_rows-1,blob_bytes=blob_bytes-length(OLD.value_blob)",
            "blob_bytes=blob_bytes+length(NEW.value_blob)-length(OLD.value_blob)",
        ),
    ] {
        let old = visible("OLD");
        let new = visible("NEW");
        db.execute_batch(&format!("
          CREATE TABLE {name}_rows(namespace TEXT NOT NULL,key TEXT NOT NULL,{payload} {ty} NOT NULL,
            born INTEGER NOT NULL DEFAULT 0 CHECK(born>=0),removed INTEGER NOT NULL DEFAULT 0 CHECK(removed>=0));
          CREATE INDEX {name}_address ON {name}_rows(namespace,key);
          CREATE UNIQUE INDEX {name}_staged_address ON {name}_rows(born,namespace,key) WHERE born>0;
          CREATE INDEX {name}_retired ON {name}_rows(removed) WHERE removed>0;
          CREATE VIEW {name}(namespace,key,{payload},rowid) AS
            SELECT r.namespace,r.key,r.{payload},r.rowid FROM {name}_rows r WHERE {};
          CREATE TRIGGER {name}_insert INSTEAD OF INSERT ON {name} BEGIN
            SELECT CASE WHEN EXISTS(SELECT 1 FROM {name} WHERE namespace=NEW.namespace AND key=NEW.key)
              THEN RAISE(ABORT,'duplicate logical archive address') END;
            INSERT INTO {name}_rows(namespace,key,{payload}) VALUES(NEW.namespace,NEW.key,NEW.{payload});
          END;
          CREATE TRIGGER {name}_update INSTEAD OF UPDATE ON {name} BEGIN
            UPDATE {name}_rows SET namespace=NEW.namespace,key=NEW.key,{payload}=NEW.{payload} WHERE rowid=OLD.rowid;
          END;
          CREATE TRIGGER {name}_delete INSTEAD OF DELETE ON {name} BEGIN
            DELETE FROM {name}_rows WHERE rowid=OLD.rowid;
          END;
          CREATE TRIGGER {name}_count_insert AFTER INSERT ON {name}_rows WHEN {new} BEGIN
            UPDATE bm_store_root SET {before} WHERE singleton=1;
          END;
          CREATE TRIGGER {name}_count_delete AFTER DELETE ON {name}_rows WHEN {old} BEGIN
            UPDATE bm_store_root SET {after} WHERE singleton=1;
          END;",visible("r")))?;
        if !update.is_empty() {
            db.execute_batch(&format!("CREATE TRIGGER {name}_count_update AFTER UPDATE OF {payload} ON {name}_rows WHEN {new} BEGIN
                UPDATE bm_store_root SET {update} WHERE singleton=1; END;"))?;
        }
    }
    Ok(())
}
