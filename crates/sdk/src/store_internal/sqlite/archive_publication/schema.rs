//! The public event log resolves each physical owner to one complete generation.
//! The physical row ID is independent of the sequence exposed by the SDK.
use super::*;

pub(in super::super) fn install(db: &Connection) -> rusqlite::Result<()> {
    // The same expression is used for both inserts in the writable view. It
    // matches event_matches_scoped_projection, including a non-owning subject.
    let address = "CASE WHEN json_valid(NEW.event_json) THEN json_array(
       coalesce(NEW.event_json ->> '$.scope.memory_space_id',''),
       coalesce(NEW.event_json ->> '$.scope.physical_owning_scope.kind',''),
       coalesce(NEW.event_json ->> '$.scope.physical_owning_scope.mounted_subject_id',''),
       CASE WHEN NEW.event_json ->> '$.scope.physical_owning_scope.kind'='shared_program' THEN ''
            ELSE coalesce(NEW.event_json ->> '$.scope.subject_id','') END)
       ELSE json_array('','','','') END";
    db.execute_batch(&DDL.replace("$ADDRESS", address))?;
    super::document_schema::install(db)
}

const DDL: &str = r#"
CREATE TABLE bm_archive_clock(
    singleton INTEGER PRIMARY KEY CHECK(singleton=1),
    logical_revision INTEGER NOT NULL CHECK(logical_revision>0),
    source_revision INTEGER NOT NULL CHECK(source_revision>=logical_revision),
    event_high INTEGER NOT NULL CHECK(event_high>=0)
) STRICT;
INSERT INTO bm_archive_clock VALUES(1,1,1,0);
CREATE TABLE bm_archive_owners(
    address TEXT PRIMARY KEY,
    generation INTEGER NOT NULL DEFAULT 0,
    event_count INTEGER NOT NULL DEFAULT 0 CHECK(event_count>=0),
    pending INTEGER,
    space TEXT GENERATED ALWAYS AS (json_extract(address,'$[0]')) VIRTUAL,
    owner_kind TEXT GENERATED ALWAYS AS (json_extract(address,'$[1]')) VIRTUAL,
    owner TEXT GENERATED ALWAYS AS (json_extract(address,'$[2]')) VIRTUAL,
    subject TEXT GENERATED ALWAYS AS (json_extract(address,'$[3]')) VIRTUAL
) STRICT;
CREATE UNIQUE INDEX bm_archive_scope_address ON bm_archive_owners(space,owner_kind,owner,subject);
CREATE UNIQUE INDEX bm_archive_single_pending ON bm_archive_owners((1)) WHERE pending IS NOT NULL;
CREATE TABLE bm_archive_generations(
    id INTEGER PRIMARY KEY AUTOINCREMENT, address TEXT NOT NULL,
    expected_revision INTEGER NOT NULL,
    event_count INTEGER NOT NULL DEFAULT 0 CHECK(event_count>=0),
    published INTEGER NOT NULL DEFAULT 0 CHECK(published IN (0,1)),
    sealed INTEGER NOT NULL DEFAULT 0 CHECK(sealed IN (0,1)),
    json_count INTEGER NOT NULL DEFAULT 0, blob_count INTEGER NOT NULL DEFAULT 0,
    blob_bytes INTEGER NOT NULL DEFAULT 0, old_json INTEGER NOT NULL DEFAULT 0,
    old_blob INTEGER NOT NULL DEFAULT 0, old_bytes INTEGER NOT NULL DEFAULT 0
) STRICT;
CREATE TABLE bm_archive_retired(
    address TEXT NOT NULL, generation INTEGER NOT NULL,
    PRIMARY KEY(address,generation)
) WITHOUT ROWID;
CREATE TABLE bm_event_rows(
    physical_id INTEGER PRIMARY KEY, address TEXT NOT NULL, generation INTEGER NOT NULL,
    sequence INTEGER NOT NULL CHECK(sequence>0), event_id TEXT NOT NULL, event_json TEXT NOT NULL,
    UNIQUE(address,generation,event_id)
) STRICT;
CREATE UNIQUE INDEX bm_event_scope_sequence ON bm_event_rows(address,sequence,generation);
CREATE INDEX bm_event_global_sequence ON bm_event_rows(sequence);
CREATE INDEX bm_event_id ON bm_event_rows(event_id);
CREATE VIEW bm_event_log(sequence,event_id,event_json,protected) AS
    SELECT e.sequence,e.event_id,e.event_json,e.generation=-1 FROM bm_event_rows e
    JOIN bm_archive_owners h ON h.address=e.address AND (h.generation=e.generation OR e.generation=-1);
CREATE VIEW bm_scoped_events AS
    SELECT e.sequence,e.event_id,e.event_json,h.space,h.owner_kind,h.owner,h.subject
    FROM bm_archive_owners h JOIN bm_event_rows e ON e.address=h.address AND (e.generation=h.generation OR e.generation=-1);
CREATE TRIGGER bm_event_insert INSTEAD OF INSERT ON bm_event_log BEGIN
    SELECT CASE WHEN EXISTS(SELECT 1 FROM bm_event_log WHERE event_id=NEW.event_id)
           THEN RAISE(ABORT,'UNIQUE constraint failed: bm_event_log.event_id') END;
    INSERT INTO bm_archive_owners(address) VALUES($ADDRESS) ON CONFLICT DO NOTHING;
    UPDATE bm_archive_clock SET event_high=event_high+1 WHERE singleton=1;
    INSERT INTO bm_event_rows(address,generation,sequence,event_id,event_json)
       SELECT h.address,CASE WHEN NEW.protected THEN -1 ELSE h.generation END,c.event_high,NEW.event_id,NEW.event_json FROM bm_archive_owners h,
       bm_archive_clock c WHERE h.address=$ADDRESS AND c.singleton=1;
    UPDATE bm_archive_owners SET event_count=event_count+1 WHERE address=$ADDRESS AND coalesce(NEW.protected,0)=0;
    UPDATE bm_store_root SET event_rows=event_rows+1 WHERE singleton=1;
END;
CREATE TRIGGER bm_event_delete INSTEAD OF DELETE ON bm_event_log BEGIN
    UPDATE bm_archive_owners SET event_count=event_count-1 WHERE address IN
      (SELECT e.address FROM bm_event_rows e WHERE e.event_id=OLD.event_id
       AND e.generation=bm_archive_owners.generation AND e.address=bm_archive_owners.address);
    DELETE FROM bm_event_rows WHERE event_id=OLD.event_id AND EXISTS
      (SELECT 1 FROM bm_archive_owners h WHERE h.address=bm_event_rows.address AND (h.generation=bm_event_rows.generation OR bm_event_rows.generation=-1));
    UPDATE bm_store_root SET event_rows=event_rows-1 WHERE singleton=1;
END;
"#;
