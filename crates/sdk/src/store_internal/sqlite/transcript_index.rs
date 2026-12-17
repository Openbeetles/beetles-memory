//! A catalog head is one portable, governed record. SQLite owns its persistent
//! ordering. Inserts, lifecycle changes and archive replacements all maintain the
//! same indexes as part of the transaction that writes the head.
use super::*;
use bm_core::memory::ConversationCatalogHead;

pub(super) const DDL: &str = r#"
CREATE INDEX bm_v33_turn_scope_sequence ON bm_kv_rows(
    json_extract(value_json,'$.key.memory_space_id'),json_extract(value_json,'$.mounted_subject_id'),
    json_extract(value_json,'$.key.channel_id'),json_extract(value_json,'$.key.conversation_id'),
    substr('00000000000000000000'||(value_json -> '$.turn_seq'),-20)
) WHERE namespace='conversation_transcript_turn'
  AND json_extract(value_json,'$.turn_phase.phase')='settled';
CREATE INDEX bm_v33_turn_disclosure_learning ON bm_kv_rows(key)
WHERE namespace='conversation_transcript_turn'
  AND (json_type(value_json,'$.learning_evidence')='object'
       OR json_type(value_json,'$.selection_receipt_id')='text'
       OR json_array_length(value_json,'$.settled_summary.tool_observations')>0);
CREATE VIEW bm_transcript_catalog AS
SELECT key AS document_key, value_json AS head,
       json_extract(value_json, '$.key.memory_space_id') AS space,
       json_extract(value_json, '$.mounted_subject_id') AS subject,
       json_extract(value_json, '$.key.channel_id') AS channel,
       json_extract(value_json, '$.key.conversation_id') AS conversation,
       substr('00000000000000000000' || coalesce(value_json -> '$.disclosed.active.last_observed_at','0'),-20) AS activity,
       max(substr('00000000000000000000' || coalesce(value_json -> '$.disclosed.active.last_observed_at','0'),-20), substr('00000000000000000000' || coalesce(value_json -> '$.disclosed.archived.last_observed_at','0'),-20)) AS activity_with_archived,
       json_extract(value_json, '$.disclosed.active.turn_count') > 0 AS active,
       json_extract(value_json, '$.disclosed.archived.turn_count') > 0 AS archived,
       substr('00000000000000000000' || coalesce(value_json -> '$.lifecycle.active.last_observed_at','0'),-20) AS owner_activity,
       max(substr('00000000000000000000' || coalesce(value_json -> '$.lifecycle.active.last_observed_at','0'),-20), substr('00000000000000000000' || coalesce(value_json -> '$.lifecycle.archived.last_observed_at','0'),-20)) AS owner_activity_with_archived,
       json_extract(value_json, '$.lifecycle.active.turn_count') > 0 AS owner_active,
       json_extract(value_json, '$.lifecycle.archived.turn_count') > 0 AS owner_archived
FROM bm_kv WHERE namespace = 'conversation_catalog_heads';
CREATE INDEX bm_catalog_scope ON bm_kv_rows(json_extract(value_json, '$.key.memory_space_id'),json_extract(value_json, '$.mounted_subject_id'))
WHERE namespace = 'conversation_catalog_heads';
CREATE INDEX bm_catalog_subject_order ON bm_kv_rows(
    json_extract(value_json, '$.key.memory_space_id'),
    json_extract(value_json, '$.mounted_subject_id'),
    substr('00000000000000000000' || coalesce(value_json -> '$.disclosed.active.last_observed_at','0'),-20) DESC,
    json_extract(value_json, '$.key.conversation_id') DESC,
    json_extract(value_json, '$.key.channel_id') DESC
) WHERE namespace = 'conversation_catalog_heads' AND json_extract(value_json, '$.disclosed.active.turn_count') > 0;
CREATE INDEX bm_catalog_channel_order ON bm_kv_rows(
    json_extract(value_json, '$.key.memory_space_id'),
    json_extract(value_json, '$.mounted_subject_id'),
    json_extract(value_json, '$.key.channel_id'),
    substr('00000000000000000000' || coalesce(value_json -> '$.disclosed.active.last_observed_at','0'),-20) DESC,
    json_extract(value_json, '$.key.conversation_id') DESC
) WHERE namespace = 'conversation_catalog_heads' AND json_extract(value_json, '$.disclosed.active.turn_count') > 0;
CREATE INDEX bm_catalog_subject_order_with_archived ON bm_kv_rows(
    json_extract(value_json, '$.key.memory_space_id'),
    json_extract(value_json, '$.mounted_subject_id'),
    max(substr('00000000000000000000' || coalesce(value_json -> '$.disclosed.active.last_observed_at','0'),-20), substr('00000000000000000000' || coalesce(value_json -> '$.disclosed.archived.last_observed_at','0'),-20)) DESC,
    json_extract(value_json, '$.key.conversation_id') DESC,
    json_extract(value_json, '$.key.channel_id') DESC
) WHERE namespace = 'conversation_catalog_heads' AND (json_extract(value_json, '$.disclosed.active.turn_count') > 0 OR json_extract(value_json, '$.disclosed.archived.turn_count') > 0);
CREATE INDEX bm_catalog_channel_order_with_archived ON bm_kv_rows(
    json_extract(value_json, '$.key.memory_space_id'),
    json_extract(value_json, '$.mounted_subject_id'),
    json_extract(value_json, '$.key.channel_id'),
    max(substr('00000000000000000000' || coalesce(value_json -> '$.disclosed.active.last_observed_at','0'),-20), substr('00000000000000000000' || coalesce(value_json -> '$.disclosed.archived.last_observed_at','0'),-20)) DESC,
    json_extract(value_json, '$.key.conversation_id') DESC
) WHERE namespace = 'conversation_catalog_heads' AND (json_extract(value_json, '$.disclosed.active.turn_count') > 0 OR json_extract(value_json, '$.disclosed.archived.turn_count') > 0);
CREATE INDEX bm_catalog_subject_order_owner ON bm_kv_rows(
    json_extract(value_json, '$.key.memory_space_id'),
    json_extract(value_json, '$.mounted_subject_id'),
    substr('00000000000000000000' || coalesce(value_json -> '$.lifecycle.active.last_observed_at','0'),-20) DESC,
    json_extract(value_json, '$.key.conversation_id') DESC,
    json_extract(value_json, '$.key.channel_id') DESC
) WHERE namespace = 'conversation_catalog_heads' AND json_extract(value_json, '$.lifecycle.active.turn_count') > 0;
CREATE INDEX bm_catalog_channel_order_owner ON bm_kv_rows(
    json_extract(value_json, '$.key.memory_space_id'),
    json_extract(value_json, '$.mounted_subject_id'),
    json_extract(value_json, '$.key.channel_id'),
    substr('00000000000000000000' || coalesce(value_json -> '$.lifecycle.active.last_observed_at','0'),-20) DESC,
    json_extract(value_json, '$.key.conversation_id') DESC
) WHERE namespace = 'conversation_catalog_heads' AND json_extract(value_json, '$.lifecycle.active.turn_count') > 0;
CREATE INDEX bm_catalog_subject_order_owner_with_archived ON bm_kv_rows(
    json_extract(value_json, '$.key.memory_space_id'),
    json_extract(value_json, '$.mounted_subject_id'),
    max(substr('00000000000000000000' || coalesce(value_json -> '$.lifecycle.active.last_observed_at','0'),-20), substr('00000000000000000000' || coalesce(value_json -> '$.lifecycle.archived.last_observed_at','0'),-20)) DESC,
    json_extract(value_json, '$.key.conversation_id') DESC,
    json_extract(value_json, '$.key.channel_id') DESC
) WHERE namespace = 'conversation_catalog_heads' AND (json_extract(value_json, '$.lifecycle.active.turn_count') > 0 OR json_extract(value_json, '$.lifecycle.archived.turn_count') > 0);
CREATE INDEX bm_catalog_channel_order_owner_with_archived ON bm_kv_rows(
    json_extract(value_json, '$.key.memory_space_id'),
    json_extract(value_json, '$.mounted_subject_id'),
    json_extract(value_json, '$.key.channel_id'),
    max(substr('00000000000000000000' || coalesce(value_json -> '$.lifecycle.active.last_observed_at','0'),-20), substr('00000000000000000000' || coalesce(value_json -> '$.lifecycle.archived.last_observed_at','0'),-20)) DESC,
    json_extract(value_json, '$.key.conversation_id') DESC
) WHERE namespace = 'conversation_catalog_heads' AND (json_extract(value_json, '$.lifecycle.active.turn_count') > 0 OR json_extract(value_json, '$.lifecycle.archived.turn_count') > 0);
CREATE INDEX bm_procedural_feedback_jobs_scope ON bm_kv_rows(
    value_json ->> '$.work.kind',
    value_json ->> '$.work.source.identity.memory_space_id',
    value_json ->> '$.work.source.identity.mounted_subject_id',
    value_json ->> '$.work.source.identity.channel_id',
    value_json ->> '$.work.source.identity.conversation_id',
    value_json ->> '$.work.source.identity.turn_id'
) WHERE namespace='procedural_feedback_jobs';
"#;

pub(super) const STAGE: &str = "conversation_transcript_catalog_index";

pub(super) fn window(
    db: &Connection,
    selection: &super::super::transcript_query::CatalogSelection<'_>,
    after: Option<(u64, &str, &str)>,
    limit: usize,
) -> Result<Vec<ConversationCatalogHead>> {
    use rusqlite::types::Value as SqlValue;
    let super::super::transcript_query::CatalogSelection {
        space,
        subject,
        channel,
        conversation,
        view,
        include_archived: archived,
    } = *selection;
    let owner = view == bm_core::memory::TranscriptReplayView::RawOwnerOnly;
    let activity = match (owner, archived) {
        (true, true) => "owner_activity_with_archived",
        (true, false) => "owner_activity",
        (false, true) => "activity_with_archived",
        (false, false) => "activity",
    };
    let mut sql = String::from(
        "SELECT document_key,head FROM bm_transcript_catalog WHERE space=? AND subject=?",
    );
    let mut args = vec![
        SqlValue::from(space.to_owned()),
        SqlValue::from(subject.to_owned()),
    ];
    if let Some(channel) = channel {
        sql.push_str(" AND channel=?");
        args.push(channel.to_owned().into());
    }
    if let Some(id) = conversation {
        sql.push_str(" AND conversation=?");
        args.push(id.to_owned().into());
    }
    sql.push_str(match (owner, archived) {
        (true, true) => " AND (owner_active OR owner_archived)",
        (true, false) => " AND owner_active",
        (false, true) => " AND (active OR archived)",
        (false, false) => " AND active",
    });
    if let Some((time, conversation, last_channel)) = after {
        if channel.is_some() {
            sql.push_str(&format!(" AND ({activity},conversation)<(?,?)"));
        } else {
            sql.push_str(&format!(" AND ({activity},conversation,channel)<(?,?,?)"));
        }
        args.push(format!("{time:020}").into());
        args.push(conversation.to_owned().into());
        if channel.is_none() {
            args.push(last_channel.to_owned().into());
        }
    }
    sql.push_str(&format!(" ORDER BY {activity} DESC,conversation DESC"));
    if channel.is_none() {
        sql.push_str(",channel DESC");
    }
    sql.push_str(" LIMIT ?");
    args.push(SqlValue::Integer(
        i64::try_from(limit).map_err(|_| Error::config(STAGE, "invalid page limit"))?,
    ));
    let mut statement = db
        .prepare_cached(&sql)
        .map_err(|error| Error::storage(STAGE, error))?;
    let mut rows = statement
        .query(rusqlite::params_from_iter(&args))
        .map_err(|error| Error::storage(STAGE, error))?;
    let mut heads = Vec::new();
    while let Some(row) = rows.next().map_err(|error| Error::storage(STAGE, error))? {
        let key = row
            .get_ref(0)
            .and_then(|value| Ok(value.as_str()?))
            .map_err(|error| Error::storage(STAGE, error))?;
        let raw = row
            .get_ref(1)
            .and_then(|value| Ok(value.as_str()?))
            .map_err(|error| Error::storage(STAGE, error))?;
        let head: ConversationCatalogHead =
            serde_json::from_str(raw).map_err(|error| Error::config(STAGE, error.to_string()))?;
        head.validate()?;
        if head.key.memory_space_id != space
            || head.mounted_subject_id != subject
            || channel.is_some_and(|channel| channel != head.key.channel_id)
            || conversation.is_some_and(|id| id != head.key.conversation_id)
            || super::super::transcript_query::catalog_head_key(&head.key, subject) != key
        {
            return Err(Error::config(
                STAGE,
                "indexed catalog row differs from owner",
            ));
        }
        heads.push(head);
    }
    Ok(heads)
}

pub(super) fn scoped_document_keys(
    db: &Connection,
    space: &str,
    subject: &str,
    max: usize,
) -> Result<Vec<String>> {
    let mut statement = db
        .prepare_cached(
            "SELECT document_key FROM bm_transcript_catalog WHERE space=?1 AND subject=?2 LIMIT ?3",
        )
        .map_err(|error| Error::storage(STAGE, error))?;
    let limit = i64::try_from(max.saturating_add(1)).unwrap_or(i64::MAX);
    let rows = statement
        .query_map(params![space, subject, limit], |row| row.get(0))
        .map_err(|error| Error::storage(STAGE, error))?;
    let keys = rows
        .collect::<rusqlite::Result<Vec<String>>>()
        .map_err(|error| Error::storage(STAGE, error))?;
    if keys.len() > max {
        return Err(store_budget_error(
            "scoped catalog exceeds the archive operation budget",
        ));
    }
    Ok(keys)
}

/// Verify both directions under the caller's pinned read transaction. Only the
/// current owner or scope record is materialized, including for large catalogs.
pub(super) fn verify(db: &Connection) -> Result<()> {
    use crate::store_internal::recall_index::{
        ConversationRecallManifest, TypedRecallIndex, CONVERSATION_RECALL_MANIFEST_NAMESPACE,
    };
    use crate::store_internal::transcript_query::{
        catalog_head_key, catalog_state_key, TranscriptCatalogState,
        TRANSCRIPT_CATALOG_HEAD_NAMESPACE, TRANSCRIPT_CATALOG_STATE_NAMESPACE,
    };

    let mut read = db
        .prepare_cached("SELECT key,value_json FROM bm_kv WHERE namespace=? ORDER BY key")
        .map_err(sql_error)?;
    let mut owners = read
        .query([CONVERSATION_RECALL_MANIFEST_NAMESPACE])
        .map_err(sql_error)?;
    while let Some(row) = owners.next().map_err(sql_error)? {
        let row_key: String = row.get(0).map_err(sql_error)?;
        let manifest: ConversationRecallManifest = decode(row, 1)?;
        manifest.validate()?;
        if manifest.physical_key != row_key {
            return Err(Error::config(STAGE, "transcript owner address mismatch"));
        }
        let key = bm_core::memory::ConversationKey::new(
            &manifest.memory_space_id,
            &manifest.channel_id,
            &manifest.conversation_id,
        )?;
        let head: ConversationCatalogHead = db
            .query_row(
                "SELECT value_json FROM bm_kv WHERE namespace=?1 AND key=?2",
                params![
                    TRANSCRIPT_CATALOG_HEAD_NAMESPACE,
                    catalog_head_key(&key, &manifest.mounted_subject_id)
                ],
                |r| r.get::<_, String>(0),
            )
            .map_err(sql_error)
            .and_then(|raw| {
                serde_json::from_str(&raw).map_err(|e| Error::config(STAGE, e.to_string()))
            })?;
        head.validate()?;
        if head.key != key
            || head.mounted_subject_id != manifest.mounted_subject_id
            || head.revision != manifest.revision
            || head.head_digest != manifest.head_digest
            || head.turn_count != manifest.turn_count
        {
            return Err(Error::config(
                STAGE,
                "catalog differs from its canonical owner",
            ));
        }
        for channel in [None, Some(key.channel_id.as_str())] {
            let present: bool = db
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM bm_kv WHERE namespace=?1 AND key=?2)",
                    params![
                        TRANSCRIPT_CATALOG_STATE_NAMESPACE,
                        catalog_state_key(&key.memory_space_id, &head.mounted_subject_id, channel)
                    ],
                    |r| r.get(0),
                )
                .map_err(sql_error)?;
            if !present {
                return Err(Error::config(STAGE, "catalog scope state missing"));
            }
        }
    }
    drop(owners);
    let extra: bool = db.query_row("SELECT (SELECT COUNT(*) FROM bm_transcript_catalog) != (SELECT COUNT(*) FROM bm_kv WHERE namespace=?1)",[CONVERSATION_RECALL_MANIFEST_NAMESPACE],|r|r.get(0)).map_err(sql_error)?;
    if extra {
        return Err(Error::config(
            STAGE,
            "catalog has an orphaned or missing conversation",
        ));
    }
    let mut states = read
        .query([TRANSCRIPT_CATALOG_STATE_NAMESPACE])
        .map_err(sql_error)?;
    while let Some(row) = states.next().map_err(sql_error)? {
        let state: TranscriptCatalogState = decode(row, 1)?;
        let address: String = row.get(0).map_err(sql_error)?;
        let channel = state.channel_id.as_deref();
        state.validate(&state.memory_space_id, &state.mounted_subject_id, channel)?;
        if address != catalog_state_key(&state.memory_space_id, &state.mounted_subject_id, channel)
        {
            return Err(Error::config(STAGE, "catalog state address mismatch"));
        }
        let counts: (i64,i64,i64,i64,i64)=db.query_row("SELECT count(*),coalesce(sum(active),0),coalesce(sum(active OR archived),0),coalesce(sum(owner_active),0),coalesce(sum(owner_active OR owner_archived),0) FROM bm_transcript_catalog WHERE space=?1 AND subject=?2 AND (?3 IS NULL OR channel=?3)",params![state.memory_space_id,state.mounted_subject_id,channel],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?))).map_err(sql_error)?;
        if (
            counts.0 as u64,
            counts.1 as u64,
            counts.2 as u64,
            counts.3 as u64,
            counts.4 as u64,
        ) != (
            state.entry_count,
            state.active_count,
            state.active_or_archived_count,
            state.owner_active_count,
            state.owner_active_or_archived_count,
        ) {
            return Err(Error::config(
                STAGE,
                "catalog scope totals differ from its rows",
            ));
        }
    }
    super::message_index::verify(db)
}

fn decode<T: serde::de::DeserializeOwned>(row: &rusqlite::Row<'_>, column: usize) -> Result<T> {
    let raw = row
        .get_ref(column)
        .and_then(|value| Ok(value.as_str()?))
        .map_err(sql_error)?;
    serde_json::from_str(raw).map_err(|error| Error::config(STAGE, error.to_string()))
}

fn sql_error(error: rusqlite::Error) -> Error {
    Error::storage(STAGE, error)
}

pub(super) use super::repair_transcript::repair_derived;
