//! Clean Store v37 SQLite DDL: regular rowid `bm_kv`/`bm_blobs`, expression indexes,
//! and `WITHOUT ROWID` inverted message term tables.

use bm_core::{Error, Result};
use rusqlite::Connection;

use crate::storage::schema::{STORE_SCHEMA_ID, STORE_SCHEMA_VERSION};

/// ASCII `"BMEM"` SQLite application identifier.
pub(crate) const SQLITE_APPLICATION_ID: i32 = 0x424D_454D;
pub(crate) const SQLITE_DDL_STAGE: &str = "storage_sqlite_ddl";

fn derr(e: rusqlite::Error) -> Error {
    Error::storage(SQLITE_DDL_STAGE, e)
}

pub(crate) const CORE_TABLES_DDL: &str = r#"
CREATE TABLE bm_meta (id INTEGER PRIMARY KEY CHECK (id = 1), schema_id TEXT NOT NULL, schema_version INTEGER NOT NULL, store_id BLOB NOT NULL CHECK (length(store_id) = 16), generation INTEGER NOT NULL CHECK (generation >= 0), created_at INTEGER NOT NULL);
CREATE TABLE bm_kv (namespace TEXT NOT NULL, key TEXT NOT NULL, value_json TEXT NOT NULL, updated_seq INTEGER NOT NULL, UNIQUE (namespace, key));
CREATE TABLE bm_blobs (namespace TEXT NOT NULL, key TEXT NOT NULL, value_blob BLOB NOT NULL, sha256 BLOB NOT NULL CHECK (length(sha256) = 32), byte_len INTEGER NOT NULL CHECK (byte_len >= 0), UNIQUE (namespace, key));
CREATE TABLE bm_events (seq INTEGER PRIMARY KEY AUTOINCREMENT, event_id TEXT NOT NULL UNIQUE, memory_space_id TEXT NOT NULL, subject_id TEXT NOT NULL, kind TEXT NOT NULL, payload_json TEXT NOT NULL);
"#;

pub(crate) const INDEXES_AND_VIEWS_DDL: &str = r#"
CREATE INDEX IF NOT EXISTS bm_events_scope_seq ON bm_events(memory_space_id, subject_id, seq);
CREATE INDEX IF NOT EXISTS bm_v33_turn_scope_sequence ON bm_kv(json_extract(value_json, '$.key.memory_space_id'), json_extract(value_json, '$.mounted_subject_id'), json_extract(value_json, '$.key.channel_id'), json_extract(value_json, '$.key.conversation_id'), substr('00000000000000000000' || (value_json -> '$.turn_seq'), -20)) WHERE namespace = 'conversation_transcript_turn' AND json_extract(value_json, '$.turn_phase.phase') = 'settled';
CREATE INDEX IF NOT EXISTS bm_v33_turn_disclosure_learning ON bm_kv(key) WHERE namespace = 'conversation_transcript_turn' AND (json_type(value_json, '$.learning_evidence') = 'object' OR json_type(value_json, '$.selection_receipt_id') = 'text' OR json_array_length(value_json, '$.settled_summary.tool_observations') > 0);
CREATE VIEW IF NOT EXISTS bm_transcript_catalog AS
SELECT key AS document_key, value_json AS head, json_extract(value_json, '$.key.memory_space_id') AS space, json_extract(value_json, '$.mounted_subject_id') AS subject, json_extract(value_json, '$.key.channel_id') AS channel, json_extract(value_json, '$.key.conversation_id') AS conversation,
  substr('00000000000000000000' || coalesce(value_json -> '$.disclosed.active.last_observed_at', '0'), -20) AS activity,
  max(substr('00000000000000000000' || coalesce(value_json -> '$.disclosed.active.last_observed_at', '0'), -20), substr('00000000000000000000' || coalesce(value_json -> '$.disclosed.archived.last_observed_at', '0'), -20)) AS activity_with_archived,
  json_extract(value_json, '$.disclosed.active.turn_count') > 0 AS active, json_extract(value_json, '$.disclosed.archived.turn_count') > 0 AS archived,
  substr('00000000000000000000' || coalesce(value_json -> '$.lifecycle.active.last_observed_at', '0'), -20) AS owner_activity,
  max(substr('00000000000000000000' || coalesce(value_json -> '$.lifecycle.active.last_observed_at', '0'), -20), substr('00000000000000000000' || coalesce(value_json -> '$.lifecycle.archived.last_observed_at', '0'), -20)) AS owner_activity_with_archived,
  json_extract(value_json, '$.lifecycle.active.turn_count') > 0 AS owner_active, json_extract(value_json, '$.lifecycle.archived.turn_count') > 0 AS owner_archived
FROM bm_kv WHERE namespace = 'conversation_catalog_heads';
CREATE INDEX IF NOT EXISTS bm_catalog_scope ON bm_kv(json_extract(value_json, '$.key.memory_space_id'), json_extract(value_json, '$.mounted_subject_id')) WHERE namespace = 'conversation_catalog_heads';

CREATE INDEX IF NOT EXISTS bm_catalog_subject_order ON bm_kv(
  json_extract(value_json, '$.key.memory_space_id'), json_extract(value_json, '$.mounted_subject_id'),
  substr('00000000000000000000' || coalesce(value_json -> '$.disclosed.active.last_observed_at', '0'), -20) DESC,
  json_extract(value_json, '$.key.conversation_id') DESC, json_extract(value_json, '$.key.channel_id') DESC
) WHERE namespace = 'conversation_catalog_heads' AND json_extract(value_json, '$.disclosed.active.turn_count') > 0;
CREATE INDEX IF NOT EXISTS bm_catalog_channel_order ON bm_kv(
  json_extract(value_json, '$.key.memory_space_id'), json_extract(value_json, '$.mounted_subject_id'), json_extract(value_json, '$.key.channel_id'),
  substr('00000000000000000000' || coalesce(value_json -> '$.disclosed.active.last_observed_at', '0'), -20) DESC, json_extract(value_json, '$.key.conversation_id') DESC
) WHERE namespace = 'conversation_catalog_heads' AND json_extract(value_json, '$.disclosed.active.turn_count') > 0;
CREATE INDEX IF NOT EXISTS bm_catalog_subject_order_with_archived ON bm_kv(
  json_extract(value_json, '$.key.memory_space_id'), json_extract(value_json, '$.mounted_subject_id'),
  max(substr('00000000000000000000' || coalesce(value_json -> '$.disclosed.active.last_observed_at', '0'), -20), substr('00000000000000000000' || coalesce(value_json -> '$.disclosed.archived.last_observed_at', '0'), -20)) DESC,
  json_extract(value_json, '$.key.conversation_id') DESC, json_extract(value_json, '$.key.channel_id') DESC
) WHERE namespace = 'conversation_catalog_heads' AND (json_extract(value_json, '$.disclosed.active.turn_count') > 0 OR json_extract(value_json, '$.disclosed.archived.turn_count') > 0);
CREATE INDEX IF NOT EXISTS bm_catalog_channel_order_with_archived ON bm_kv(
  json_extract(value_json, '$.key.memory_space_id'), json_extract(value_json, '$.mounted_subject_id'), json_extract(value_json, '$.key.channel_id'),
  max(substr('00000000000000000000' || coalesce(value_json -> '$.disclosed.active.last_observed_at', '0'), -20), substr('00000000000000000000' || coalesce(value_json -> '$.disclosed.archived.last_observed_at', '0'), -20)) DESC,
  json_extract(value_json, '$.key.conversation_id') DESC
) WHERE namespace = 'conversation_catalog_heads' AND (json_extract(value_json, '$.disclosed.active.turn_count') > 0 OR json_extract(value_json, '$.disclosed.archived.turn_count') > 0);
CREATE INDEX IF NOT EXISTS bm_catalog_subject_order_owner ON bm_kv(
  json_extract(value_json, '$.key.memory_space_id'), json_extract(value_json, '$.mounted_subject_id'),
  substr('00000000000000000000' || coalesce(value_json -> '$.lifecycle.active.last_observed_at', '0'), -20) DESC,
  json_extract(value_json, '$.key.conversation_id') DESC, json_extract(value_json, '$.key.channel_id') DESC
) WHERE namespace = 'conversation_catalog_heads' AND json_extract(value_json, '$.lifecycle.active.turn_count') > 0;
CREATE INDEX IF NOT EXISTS bm_catalog_channel_order_owner ON bm_kv(
  json_extract(value_json, '$.key.memory_space_id'), json_extract(value_json, '$.mounted_subject_id'), json_extract(value_json, '$.key.channel_id'),
  substr('00000000000000000000' || coalesce(value_json -> '$.lifecycle.active.last_observed_at', '0'), -20) DESC, json_extract(value_json, '$.key.conversation_id') DESC
) WHERE namespace = 'conversation_catalog_heads' AND json_extract(value_json, '$.lifecycle.active.turn_count') > 0;
CREATE INDEX IF NOT EXISTS bm_catalog_subject_order_owner_with_archived ON bm_kv(
  json_extract(value_json, '$.key.memory_space_id'), json_extract(value_json, '$.mounted_subject_id'),
  max(substr('00000000000000000000' || coalesce(value_json -> '$.lifecycle.active.last_observed_at', '0'), -20), substr('00000000000000000000' || coalesce(value_json -> '$.lifecycle.archived.last_observed_at', '0'), -20)) DESC,
  json_extract(value_json, '$.key.conversation_id') DESC, json_extract(value_json, '$.key.channel_id') DESC
) WHERE namespace = 'conversation_catalog_heads' AND (json_extract(value_json, '$.lifecycle.active.turn_count') > 0 OR json_extract(value_json, '$.lifecycle.archived.turn_count') > 0);
CREATE INDEX IF NOT EXISTS bm_catalog_channel_order_owner_with_archived ON bm_kv(
  json_extract(value_json, '$.key.memory_space_id'), json_extract(value_json, '$.mounted_subject_id'), json_extract(value_json, '$.key.channel_id'),
  max(substr('00000000000000000000' || coalesce(value_json -> '$.lifecycle.active.last_observed_at', '0'), -20), substr('00000000000000000000' || coalesce(value_json -> '$.lifecycle.archived.last_observed_at', '0'), -20)) DESC,
  json_extract(value_json, '$.key.conversation_id') DESC
) WHERE namespace = 'conversation_catalog_heads' AND (json_extract(value_json, '$.lifecycle.active.turn_count') > 0 OR json_extract(value_json, '$.lifecycle.archived.turn_count') > 0);
CREATE INDEX IF NOT EXISTS bm_procedural_feedback_jobs_scope ON bm_kv(
  value_json ->> '$.work.kind', value_json ->> '$.work.source.identity.memory_space_id', value_json ->> '$.work.source.identity.mounted_subject_id',
  value_json ->> '$.work.source.identity.channel_id', value_json ->> '$.work.source.identity.conversation_id', value_json ->> '$.work.source.identity.turn_id'
) WHERE namespace = 'procedural_feedback_jobs';
CREATE VIEW IF NOT EXISTS bm_transcript_messages AS
SELECT key AS document_key, value_json AS message, json_extract(value_json, '$.locator.key.memory_space_id') AS space,
  json_extract(value_json, '$.locator.mounted_subject_id') AS subject, json_extract(value_json, '$.locator.key.channel_id') AS channel,
  json_extract(value_json, '$.locator.key.conversation_id') AS conversation, json_extract(value_json, '$.lifecycle') AS lifecycle,
  json_extract(value_json, '$.redaction') AS redaction, substr('00000000000000000000' || (value_json -> '$.locator.observed_at'), -20) AS observed
FROM bm_kv WHERE namespace = 'conversation_message_index';
CREATE INDEX IF NOT EXISTS bm_messages_time ON bm_kv(
  json_extract(value_json, '$.locator.key.memory_space_id'), json_extract(value_json, '$.locator.mounted_subject_id'),
  json_extract(value_json, '$.locator.key.channel_id'), json_extract(value_json, '$.locator.key.conversation_id'),
  substr('00000000000000000000' || (value_json -> '$.locator.observed_at'), -20), key
) WHERE namespace = 'conversation_message_index';
CREATE INDEX IF NOT EXISTS bm_messages_scope_time ON bm_kv(
  json_extract(value_json, '$.locator.key.memory_space_id'), json_extract(value_json, '$.locator.mounted_subject_id'),
  substr('00000000000000000000' || (value_json -> '$.locator.observed_at'), -20), key
) WHERE namespace = 'conversation_message_index';
CREATE TABLE IF NOT EXISTS bm_transcript_terms (
  space TEXT NOT NULL, subject TEXT NOT NULL, term BLOB NOT NULL CHECK (length(term) = 16), document_key TEXT NOT NULL,
  channel TEXT NOT NULL, conversation TEXT NOT NULL, lifecycle TEXT NOT NULL, observed TEXT NOT NULL, message_row INTEGER NOT NULL,
  PRIMARY KEY (space, subject, term, document_key, message_row)
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS bm_terms_document ON bm_transcript_terms(document_key);
CREATE INDEX IF NOT EXISTS bm_terms_row ON bm_transcript_terms(message_row);
CREATE TABLE IF NOT EXISTS bm_term_counts (
  space TEXT NOT NULL, subject TEXT NOT NULL, term BLOB NOT NULL CHECK (length(term) = 16),
  entries INTEGER NOT NULL CHECK (entries >= 0), PRIMARY KEY (space, subject, term)
) WITHOUT ROWID;
CREATE VIEW IF NOT EXISTS bm_visible_transcript_terms AS
SELECT t.space, t.subject, t.term, t.document_key, t.channel, t.conversation, t.lifecycle, t.observed
FROM bm_transcript_terms t JOIN bm_kv m ON m.rowid = t.message_row;
CREATE VIEW IF NOT EXISTS bm_visible_term_counts AS SELECT space, subject, term, entries FROM bm_term_counts;
CREATE TRIGGER IF NOT EXISTS bm_message_terms_insert AFTER INSERT ON bm_kv WHEN NEW.namespace = 'conversation_message_index'
BEGIN
  INSERT INTO bm_term_counts(space, subject, term, entries)
  SELECT NEW.value_json ->> '$.locator.key.memory_space_id', NEW.value_json ->> '$.locator.mounted_subject_id', unhex(value), 1
  FROM json_each(NEW.value_json, '$.terms') WHERE true ON CONFLICT(space, subject, term) DO UPDATE SET entries = entries + 1;
  INSERT INTO bm_transcript_terms(space, subject, term, document_key, channel, conversation, lifecycle, observed, message_row)
  SELECT NEW.value_json ->> '$.locator.key.memory_space_id', NEW.value_json ->> '$.locator.mounted_subject_id', unhex(value),
    NEW.key, NEW.value_json ->> '$.locator.key.channel_id', NEW.value_json ->> '$.locator.key.conversation_id',
    NEW.value_json ->> '$.lifecycle', substr('00000000000000000000' || (NEW.value_json -> '$.locator.observed_at'), -20), NEW.rowid
  FROM json_each(NEW.value_json, '$.terms');
END;
CREATE TRIGGER IF NOT EXISTS bm_message_terms_delete AFTER DELETE ON bm_kv WHEN OLD.namespace = 'conversation_message_index'
BEGIN
  UPDATE bm_term_counts SET entries = entries - 1 WHERE json_valid(OLD.value_json)
    AND space = (CASE WHEN json_valid(OLD.value_json) THEN OLD.value_json ->> '$.locator.key.memory_space_id' ELSE '' END)
    AND subject = (CASE WHEN json_valid(OLD.value_json) THEN OLD.value_json ->> '$.locator.mounted_subject_id' ELSE '' END)
    AND term IN (SELECT unhex(value) FROM json_each(CASE WHEN json_valid(OLD.value_json) THEN OLD.value_json ELSE '{}' END, '$.terms'));
  DELETE FROM bm_term_counts WHERE json_valid(OLD.value_json) AND entries <= 0
    AND space = (CASE WHEN json_valid(OLD.value_json) THEN OLD.value_json ->> '$.locator.key.memory_space_id' ELSE '' END)
    AND subject = (CASE WHEN json_valid(OLD.value_json) THEN OLD.value_json ->> '$.locator.mounted_subject_id' ELSE '' END)
    AND term IN (SELECT unhex(value) FROM json_each(CASE WHEN json_valid(OLD.value_json) THEN OLD.value_json ELSE '{}' END, '$.terms'));
  DELETE FROM bm_transcript_terms WHERE message_row = OLD.rowid;
END;
CREATE TRIGGER IF NOT EXISTS bm_message_terms_update AFTER UPDATE OF value_json ON bm_kv WHEN NEW.namespace = 'conversation_message_index'
BEGIN
  UPDATE bm_term_counts SET entries = entries - 1 WHERE json_valid(OLD.value_json)
    AND space = (CASE WHEN json_valid(OLD.value_json) THEN OLD.value_json ->> '$.locator.key.memory_space_id' ELSE '' END)
    AND subject = (CASE WHEN json_valid(OLD.value_json) THEN OLD.value_json ->> '$.locator.mounted_subject_id' ELSE '' END)
    AND term IN (SELECT unhex(value) FROM json_each(CASE WHEN json_valid(OLD.value_json) THEN OLD.value_json ELSE '{}' END, '$.terms'));
  DELETE FROM bm_term_counts WHERE json_valid(OLD.value_json) AND entries <= 0
    AND space = (CASE WHEN json_valid(OLD.value_json) THEN OLD.value_json ->> '$.locator.key.memory_space_id' ELSE '' END)
    AND subject = (CASE WHEN json_valid(OLD.value_json) THEN OLD.value_json ->> '$.locator.mounted_subject_id' ELSE '' END)
    AND term IN (SELECT unhex(value) FROM json_each(CASE WHEN json_valid(OLD.value_json) THEN OLD.value_json ELSE '{}' END, '$.terms'));
  DELETE FROM bm_transcript_terms WHERE message_row = OLD.rowid;
  INSERT INTO bm_term_counts(space, subject, term, entries)
  SELECT NEW.value_json ->> '$.locator.key.memory_space_id', NEW.value_json ->> '$.locator.mounted_subject_id', unhex(value), 1
  FROM json_each(NEW.value_json, '$.terms') WHERE true ON CONFLICT(space, subject, term) DO UPDATE SET entries = entries + 1;
  INSERT INTO bm_transcript_terms(space, subject, term, document_key, channel, conversation, lifecycle, observed, message_row)
  SELECT NEW.value_json ->> '$.locator.key.memory_space_id', NEW.value_json ->> '$.locator.mounted_subject_id', unhex(value),
    NEW.key, NEW.value_json ->> '$.locator.key.channel_id', NEW.value_json ->> '$.locator.key.conversation_id',
    NEW.value_json ->> '$.lifecycle', substr('00000000000000000000' || (NEW.value_json -> '$.locator.observed_at'), -20), NEW.rowid
  FROM json_each(NEW.value_json, '$.terms');
END;
"#;

pub(crate) const DERIVED_DDL_OBJECTS: &[(&str, &str)] = &[
    ("index", "bm_events_scope_seq"),
    ("index", "bm_v33_turn_scope_sequence"),
    ("index", "bm_v33_turn_disclosure_learning"),
    ("view", "bm_transcript_catalog"),
    ("index", "bm_catalog_scope"),
    ("index", "bm_catalog_subject_order"),
    ("index", "bm_catalog_channel_order"),
    ("index", "bm_catalog_subject_order_with_archived"),
    ("index", "bm_catalog_channel_order_with_archived"),
    ("index", "bm_catalog_subject_order_owner"),
    ("index", "bm_catalog_channel_order_owner"),
    ("index", "bm_catalog_subject_order_owner_with_archived"),
    ("index", "bm_catalog_channel_order_owner_with_archived"),
    ("index", "bm_procedural_feedback_jobs_scope"),
    ("view", "bm_transcript_messages"),
    ("index", "bm_messages_time"),
    ("index", "bm_messages_scope_time"),
    ("table", "bm_transcript_terms"),
    ("index", "bm_terms_document"),
    ("index", "bm_terms_row"),
    ("table", "bm_term_counts"),
    ("view", "bm_visible_transcript_terms"),
    ("view", "bm_visible_term_counts"),
    ("trigger", "bm_message_terms_insert"),
    ("trigger", "bm_message_terms_delete"),
    ("trigger", "bm_message_terms_update"),
];

pub(crate) fn ensure_derived_ddl(conn: &Connection) -> Result<()> {
    conn.execute_batch(INDEXES_AND_VIEWS_DDL).map_err(derr)
}

pub(crate) fn install_fresh_schema(
    db: &mut Connection,
    store_id: [u8; 16],
    created_at: u64,
) -> Result<()> {
    db.execute_batch("PRAGMA auto_vacuum = NONE; PRAGMA foreign_keys = ON;")
        .map_err(derr)?;
    let tx = db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(derr)?;
    tx.execute_batch(CORE_TABLES_DDL).map_err(derr)?;
    tx.execute_batch(INDEXES_AND_VIEWS_DDL).map_err(derr)?;
    tx.execute(
        "INSERT INTO bm_meta(id, schema_id, schema_version, store_id, generation, created_at)
         VALUES (1, ?1, ?2, ?3, 0, ?4)",
        rusqlite::params![
            STORE_SCHEMA_ID,
            STORE_SCHEMA_VERSION,
            store_id.as_slice(),
            created_at as i64
        ],
    )
    .map_err(derr)?;
    tx.execute_batch(&format!(
        "PRAGMA application_id = {SQLITE_APPLICATION_ID}; PRAGMA user_version = {STORE_SCHEMA_VERSION};"
    ))
    .map_err(derr)?;
    tx.commit().map_err(derr)?;
    Ok(())
}
