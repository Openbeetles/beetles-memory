//! SQLite's term table and time indexes are maintained by the same statement
//! that publishes (or withdraws) the portable message row, including restore.
use super::*;
use crate::store_internal::message_index::{
    MessageIndexCandidate, MessageIndexPosition, MessageIndexRow, MessageSelection, NAMESPACE,
    STAGE,
};
use crate::store_internal::transcript_query::decode_term_digest_16;
use rusqlite::types::Value as SqlValue;

pub(super) fn install(db: &Connection) -> rusqlite::Result<()> {
    let counters = r#"
        UPDATE bm_term_counts SET entries=entries-1
        WHERE space=OLD.value_json ->> '$.locator.key.memory_space_id' AND subject=OLD.value_json ->> '$.locator.mounted_subject_id'
          AND born=OLD.born AND removed=OLD.removed AND term IN (SELECT unhex(value) FROM json_each(OLD.value_json,'$.terms'));
        DELETE FROM bm_term_counts WHERE space=OLD.value_json ->> '$.locator.key.memory_space_id'
          AND subject=OLD.value_json ->> '$.locator.mounted_subject_id' AND born=OLD.born AND removed=OLD.removed AND entries=0
          AND term IN (SELECT unhex(value) FROM json_each(OLD.value_json,'$.terms'));
    "#;
    let add = r#"INSERT INTO bm_term_counts(space,subject,term,born,removed,entries)
        SELECT NEW.value_json ->> '$.locator.key.memory_space_id', NEW.value_json ->> '$.locator.mounted_subject_id',
        unhex(value), NEW.born,NEW.removed,1 FROM json_each(NEW.value_json,'$.terms') WHERE true
        ON CONFLICT(space,subject,term,born,removed) DO UPDATE SET entries=entries+1;"#;
    let postings = r#"INSERT INTO bm_transcript_terms(space,subject,term,document_key,channel,conversation,lifecycle,observed,message_row)
        SELECT NEW.value_json ->> '$.locator.key.memory_space_id',NEW.value_json ->> '$.locator.mounted_subject_id',
          unhex(value),NEW.key,NEW.value_json ->> '$.locator.key.channel_id',NEW.value_json ->> '$.locator.key.conversation_id',
          NEW.value_json ->> '$.lifecycle',substr('00000000000000000000'||(NEW.value_json -> '$.locator.observed_at'),-20),NEW.rowid
        FROM json_each(NEW.value_json,'$.terms');"#;
    db.execute_batch(DDL)?;
    let counts_visible = archive_publication::visible("c");
    db.execute_batch(&format!("
        CREATE VIEW bm_visible_term_counts AS SELECT c.space,c.subject,c.term,sum(c.entries) AS entries
            FROM bm_term_counts c WHERE {counts_visible} GROUP BY c.space,c.subject,c.term;
        CREATE TRIGGER bm_message_terms_insert AFTER INSERT ON bm_kv_rows WHEN NEW.namespace='conversation_message_index' BEGIN
            {add} {postings} END;
        CREATE TRIGGER bm_message_terms_delete AFTER DELETE ON bm_kv_rows WHEN OLD.namespace='conversation_message_index' BEGIN
            {counters} DELETE FROM bm_transcript_terms WHERE message_row=OLD.rowid; END;
        CREATE TRIGGER bm_message_terms_update AFTER UPDATE OF value_json ON bm_kv_rows WHEN NEW.namespace='conversation_message_index' BEGIN
            {counters} DELETE FROM bm_transcript_terms WHERE message_row=OLD.rowid; {add} {postings} END;
        CREATE TRIGGER bm_message_generation AFTER UPDATE OF born,removed ON bm_kv_rows WHEN NEW.namespace='conversation_message_index' BEGIN
            {counters} {add} END;
    "))
}

const DDL: &str = r#"
CREATE VIEW bm_transcript_messages AS
SELECT key AS document_key, value_json AS message, json_extract(value_json,'$.locator.key.memory_space_id') AS space,
       json_extract(value_json,'$.locator.mounted_subject_id') AS subject, json_extract(value_json,'$.locator.key.channel_id') AS channel,
       json_extract(value_json,'$.locator.key.conversation_id') AS conversation, json_extract(value_json,'$.lifecycle') AS lifecycle,
       json_extract(value_json,'$.redaction') AS redaction, substr('00000000000000000000'||(value_json -> '$.locator.observed_at'),-20) AS observed
FROM bm_kv WHERE namespace='conversation_message_index';
CREATE INDEX bm_messages_time ON bm_kv_rows(
       json_extract(value_json,'$.locator.key.memory_space_id'),json_extract(value_json,'$.locator.mounted_subject_id'),
       json_extract(value_json,'$.locator.key.channel_id'),json_extract(value_json,'$.locator.key.conversation_id'),
       substr('00000000000000000000'||(value_json -> '$.locator.observed_at'),-20),key) WHERE namespace='conversation_message_index';
CREATE INDEX bm_messages_scope_time ON bm_kv_rows(
       json_extract(value_json,'$.locator.key.memory_space_id'),json_extract(value_json,'$.locator.mounted_subject_id'),
       substr('00000000000000000000'||(value_json -> '$.locator.observed_at'),-20),key) WHERE namespace='conversation_message_index';
CREATE TABLE bm_transcript_terms(
       space TEXT NOT NULL, subject TEXT NOT NULL, term BLOB NOT NULL CHECK(length(term)=16), document_key TEXT NOT NULL,
       channel TEXT NOT NULL, conversation TEXT NOT NULL, lifecycle TEXT NOT NULL, observed TEXT NOT NULL,
       message_row INTEGER NOT NULL,PRIMARY KEY(space,subject,term,document_key,message_row)) WITHOUT ROWID;
CREATE INDEX bm_terms_document ON bm_transcript_terms(document_key);
CREATE INDEX bm_terms_row ON bm_transcript_terms(message_row);
CREATE TABLE bm_term_counts(space TEXT NOT NULL,subject TEXT NOT NULL,term BLOB NOT NULL CHECK(length(term)=16),
      born INTEGER NOT NULL,removed INTEGER NOT NULL,entries INTEGER NOT NULL CHECK(entries>=0),
      PRIMARY KEY(space,subject,term,born,removed)) WITHOUT ROWID;
CREATE VIEW bm_visible_transcript_terms AS SELECT t.space,t.subject,t.term,t.document_key,t.channel,t.conversation,t.lifecycle,t.observed
      FROM bm_transcript_terms t JOIN bm_kv m ON m.rowid=t.message_row;
"#;

fn storage(error: rusqlite::Error) -> Error {
    Error::storage(STAGE, error)
}

pub(super) fn window(
    db: &Connection,
    selection: &MessageSelection<'_>,
    after: Option<&MessageIndexPosition>,
    limit: usize,
) -> Result<Vec<(String, MessageIndexCandidate)>> {
    use bm_core::memory::{TranscriptLifecycleState, TranscriptLocator, TranscriptRedactionState};
    let timed = selection.terms.is_empty();
    let term_blobs: Vec<Vec<u8>> = selection
        .terms
        .iter()
        .map(|term| decode_term_digest_16(term).map(|bytes| bytes.to_vec()))
        .collect::<Result<Vec<_>>>()?;
    if after.is_none() && !timed {
        let mut check=db.prepare_cached("SELECT (SELECT COUNT(*) FROM bm_visible_transcript_terms WHERE space=?1 AND subject=?2 AND term=?3) = COALESCE((SELECT entries FROM bm_visible_term_counts WHERE space=?1 AND subject=?2 AND term=?3),0)").map_err(storage)?;
        for term in &term_blobs {
            let complete: bool = check
                .query_row(params![selection.space, selection.subject, term], |row| {
                    row.get(0)
                })
                .map_err(storage)?;
            if !complete {
                return Err(Error::config(
                    STAGE,
                    "indexed term is missing one or more message postings",
                ));
            }
        }
    }
    let mut predicate = String::from("space=?1 AND subject=?2");
    let mut args: Vec<SqlValue> = vec![
        selection.space.to_owned().into(),
        selection.subject.to_owned().into(),
    ];
    if let Some(after) = after {
        if timed {
            args.push(format!("{:020}", after.observed_at).into());
            args.push(after.key.clone().into());
            predicate.push_str(" AND (observed,document_key)>(?3,?4)");
        } else {
            args.push(after.key.clone().into());
            predicate.push_str(" AND document_key>?3");
        }
    }
    let mut bind = |fragment: &str, value: String| {
        args.push(value.into());
        predicate.push_str(&format!(" AND {fragment}?{}", args.len()));
    };
    if let Some(channel) = selection.channel {
        bind("channel=", channel.into());
    }
    if let Some(conversation) = selection.conversation {
        bind("conversation=", conversation.into());
    }
    if let Some(range) = selection.range {
        bind("observed>=", format!("{:020}", range.start_inclusive));
        bind("observed<", format!("{:020}", range.end_exclusive));
    }
    predicate.push_str(if selection.include_archived {
        " AND lifecycle IN ('active','archived')"
    } else {
        " AND lifecycle='active'"
    });
    let mut sql = if timed {
        format!("SELECT document_key FROM bm_transcript_messages WHERE {predicate} AND redaction='raw_available' ORDER BY observed,document_key")
    } else {
        // Merge the ordered term ranges, de-duplicating before the page limit.
        let branches = term_blobs
            .iter()
            .map(|term| {
                args.push(SqlValue::Blob(term.clone()));
                format!(
                    "SELECT document_key FROM bm_visible_transcript_terms WHERE {predicate} AND term=?{}",
                    args.len()
                )
            })
            .collect::<Vec<_>>();
        format!("{} ORDER BY document_key", branches.join(" UNION "))
    };
    args.push(
        i64::try_from(limit)
            .map_err(|_| Error::config(STAGE, "invalid message index limit"))?
            .into(),
    );
    sql.push_str(&format!(" LIMIT ?{}", args.len()));
    let mut statement = db.prepare_cached(&sql).map_err(storage)?;
    let mut rows = statement
        .query(rusqlite::params_from_iter(args))
        .map_err(storage)?;

    let mut bindings: Vec<SqlValue> = vec![
        SqlValue::Null,
        selection.space.to_owned().into(),
        selection.subject.to_owned().into(),
    ];
    let score = if timed {
        "0".to_owned()
    } else {
        let terms = term_blobs
            .iter()
            .map(|term| {
                bindings.push(SqlValue::Blob(term.clone()));
                format!("?{}", bindings.len())
            })
            .collect::<Vec<_>>()
            .join(",");
        format!("(SELECT COUNT(*) FROM bm_visible_transcript_terms WHERE space=?2 AND subject=?3 AND term IN ({terms}) AND document_key=?1)")
    };
    let load=format!("SELECT message -> '$.locator',message -> '$.message_sequence',message -> '$.lifecycle',message -> '$.redaction',{score}
            FROM bm_transcript_messages WHERE document_key=?1 AND space=?2 AND subject=?3");
    let mut read = db.prepare_cached(&load).map_err(storage)?;
    let mut result = Vec::new();
    while let Some(row) = rows.next().map_err(storage)? {
        let key: String = row.get(0).map_err(storage)?;
        bindings[0] = key.clone().into();
        let (locator, seq, life, redaction, score): (String, String, String, String, u32) = read
            .query_row(rusqlite::params_from_iter(&bindings), |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })
            .map_err(storage)?;
        let json = |e: serde_json::Error| Error::config(STAGE, e.to_string());
        let locator: TranscriptLocator = serde_json::from_str(&locator).map_err(json)?;
        let message_sequence: u64 = serde_json::from_str(&seq).map_err(json)?;
        let lifecycle: TranscriptLifecycleState = serde_json::from_str(&life).map_err(json)?;
        let redaction: TranscriptRedactionState = serde_json::from_str(&redaction).map_err(json)?;
        locator.validate()?;
        if locator.message_id.is_none()
            || message_sequence == 0
            || super::super::transcript_query::search_message_manifest_key(&locator) != key
            || selection
                .channel
                .is_some_and(|c| c != locator.key.channel_id)
            || selection
                .conversation
                .is_some_and(|c| c != locator.key.conversation_id)
            || selection
                .range
                .is_some_and(|r| !r.contains(locator.observed_at))
            || redaction != TranscriptRedactionState::RawAvailable
            || !(lifecycle == TranscriptLifecycleState::Active
                || (selection.include_archived && lifecycle == TranscriptLifecycleState::Archived))
            || (!timed && score == 0)
        {
            return Err(Error::config(
                STAGE,
                "native posting does not resolve to a matching message",
            ));
        }
        result.push((
            key,
            MessageIndexCandidate {
                locator,
                message_sequence,
                lifecycle,
                redaction,
                score,
            },
        ));
    }
    Ok(result)
}

/// Bounded physical-to-logical comparison under verify's pinned transaction.
pub(super) fn verify(db: &Connection) -> Result<()> {
    let (row_count, term_count) = verify_v33_message_index_rows(db)?;
    let messages: i64 = db
        .query_row("SELECT COUNT(*) FROM bm_transcript_messages", [], |r| {
            r.get(0)
        })
        .map_err(storage)?;
    if messages as u64 != row_count || !term_counts_match(db, term_count).map_err(storage)? {
        return Err(Error::config(
            STAGE,
            "orphan message, posting or inconsistent term count",
        ));
    }
    Ok(())
}

fn verify_v33_message_index_rows(db: &Connection) -> Result<(u64, u64)> {
    use crate::store_internal::unified_transcript::{
        CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE, CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE,
        CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
    };
    use bm_core::budget::TranscriptGovernanceBudget;
    use bm_core::memory::{TranscriptItemRecord, TranscriptLifecycleState, TranscriptTurnHeader};

    let mut settled_headers = Vec::new();
    {
        let mut st = db
            .prepare_cached("SELECT value_json FROM bm_kv WHERE namespace=?1 ORDER BY key")
            .map_err(storage)?;
        let mut rows = st
            .query([CONVERSATION_TRANSCRIPT_TURN_NAMESPACE])
            .map_err(storage)?;
        while let Some(row) = rows.next().map_err(storage)? {
            let raw: String = row.get(0).map_err(storage)?;
            let header: TranscriptTurnHeader =
                serde_json::from_str(&raw).map_err(|e| Error::config(STAGE, e.to_string()))?;
            header.validate_header()?;
            if header.turn_phase.is_settled() {
                settled_headers.push(header);
            }
        }
    }
    if settled_headers.is_empty() {
        return Ok((0, 0));
    }
    let dev_full_budget = TranscriptGovernanceBudget::for_profile(
        bm_core::feature_gate::ProfileId::ServerLinuxDevFull,
    );
    let mut item_st = db
        .prepare_cached(
            "SELECT value_json FROM bm_kv WHERE namespace=?1 AND key>=?2 AND key<=?3 ORDER BY key",
        )
        .map_err(storage)?;
    let mut blob_st = db
        .prepare_cached("SELECT value_blob FROM bm_blob WHERE namespace=?1 AND key=?2")
        .map_err(storage)?;
    let mut read = db
        .prepare_cached("SELECT value_json FROM bm_kv WHERE namespace=?1 AND key=?2")
        .map_err(storage)?;
    let mut postings = db
        .prepare_cached(
            "SELECT space,subject,term,channel,conversation,lifecycle,observed
             FROM bm_visible_transcript_terms WHERE document_key=?1 ORDER BY term",
        )
        .map_err(storage)?;
    let mut row_count = 0u64;
    let mut term_count = 0u64;
    for header in &settled_headers {
        if header.item_count == 0 {
            continue;
        }
        let start_key = TranscriptItemRecord::storage_key_for(
            &header.key,
            &header.mounted_subject_id,
            header.first_item_seq,
        );
        let end_key = TranscriptItemRecord::storage_key_for(
            &header.key,
            &header.mounted_subject_id,
            header.last_item_seq,
        );
        let mut items = Vec::new();
        let mut rows = item_st
            .query(params![
                CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE,
                start_key,
                end_key
            ])
            .map_err(storage)?;
        while let Some(r) = rows.next().map_err(storage)? {
            let raw: String = r.get(0).map_err(storage)?;
            let item: TranscriptItemRecord =
                serde_json::from_str(&raw).map_err(|e| Error::config(STAGE, e.to_string()))?;
            if item.turn_id == header.turn_id {
                item.validate_item()?;
                items.push(item);
            }
        }
        drop(rows);
        let expected_rows = MessageIndexRow::for_turn_header_and_items_with_blobs(
            header,
            &items,
            &dev_full_budget,
            |blob_key| {
                blob_st
                    .query_row(
                        params![CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE, blob_key],
                        |r| r.get::<_, Vec<u8>>(0),
                    )
                    .optional()
                    .map_err(storage)
            },
        )?;
        for expected in expected_rows {
            let key = expected.key();
            let raw_idx: String = read
                .query_row(params![NAMESPACE, &key], |r| r.get(0))
                .optional()
                .map_err(storage)?
                .ok_or_else(|| Error::config(STAGE, "missing_message_index_row"))?;
            let actual: MessageIndexRow =
                serde_json::from_str(&raw_idx).map_err(|e| Error::config(STAGE, e.to_string()))?;
            actual.verify_against_expected(&expected)?;
            let mut p_rows = postings.query([&key]).map_err(storage)?;
            let observed = format!("{:020}", actual.locator.observed_at);
            let lifecycle = match actual.lifecycle {
                TranscriptLifecycleState::Active => "active",
                TranscriptLifecycleState::Archived => "archived",
                _ => "",
            };
            for term in &actual.terms {
                let expected_term_bytes = decode_term_digest_16(term)?;
                let entry = p_rows
                    .next()
                    .map_err(storage)?
                    .ok_or_else(|| Error::config(STAGE, "missing native term posting"))?;
                if entry
                    .get_ref(2)
                    .and_then(|v| Ok(v.as_blob()?))
                    .map_err(storage)?
                    != expected_term_bytes.as_slice()
                {
                    return Err(Error::config(
                        STAGE,
                        "native posting differs from canonical message",
                    ));
                }
                let text_fields = [
                    (0usize, header.key.memory_space_id.as_str()),
                    (1, header.mounted_subject_id.as_str()),
                    (3, header.key.channel_id.as_str()),
                    (4, header.key.conversation_id.as_str()),
                    (5, lifecycle),
                    (6, observed.as_str()),
                ];
                for (index, value) in text_fields {
                    if entry
                        .get_ref(index)
                        .and_then(|v| Ok(v.as_str()?))
                        .map_err(storage)?
                        != value
                    {
                        return Err(Error::config(
                            STAGE,
                            "native posting differs from canonical message",
                        ));
                    }
                }
            }
            if p_rows.next().map_err(storage)?.is_some() {
                return Err(Error::config(STAGE, "orphan native term posting"));
            }
            row_count += 1;
            term_count += actual.terms.len() as u64;
        }
    }
    Ok((row_count, term_count))
}

// Both tables use (space, subject, term) as their primary key or its prefix.
// Compare one group at a time, including the total to detect orphan postings.
fn term_counts_match(db: &Connection, expected_postings: u64) -> rusqlite::Result<bool> {
    let mut counts = db.prepare(
        "SELECT space, subject, term, entries FROM bm_visible_term_counts ORDER BY space, subject, term",
    )?;
    let mut postings = db.prepare(
        "SELECT space, subject, term, COUNT(*) FROM bm_visible_transcript_terms
         GROUP BY space, subject, term ORDER BY space, subject, term",
    )?;
    let mut counts = counts.query([])?;
    let mut postings = postings.query([])?;
    let mut total = 0;
    loop {
        match (counts.next()?, postings.next()?) {
            (Some(count), Some(group)) => {
                for column in 0..4 {
                    if count.get_ref(column)? != group.get_ref(column)? {
                        return Ok(false);
                    }
                }
                total += group.get::<_, i64>(3)? as u64;
            }
            (None, None) => return Ok(total == expected_postings),
            _ => return Ok(false),
        }
    }
}
