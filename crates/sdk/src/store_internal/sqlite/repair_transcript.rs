//! Derived-only rebuild inside the caller's capacity-governed transaction.
//! An invalid or missing authority aborts the whole operation before publication.
use super::*;
use crate::store_internal::message_index::{MessageIndexRow, NAMESPACE as MESSAGES};
use crate::store_internal::recall_index::{
    ConversationRecallManifest, TypedRecallIndex, CONVERSATION_RECALL_MANIFEST_NAMESPACE,
};
use crate::store_internal::transcript_query::{
    catalog_head_key, catalog_state_key, keyring_key, CatalogAccumulator, TranscriptCatalogState,
    TRANSCRIPT_CATALOG_HEAD_NAMESPACE as HEADS, TRANSCRIPT_CATALOG_STATE_NAMESPACE as STATES,
    TRANSCRIPT_QUERY_KEYRING_NAMESPACE as KEYS,
};
use bm_core::memory::TranscriptTurnHeader;

const STAGE: &str = "sqlite_transcript_repair";
fn sql(e: rusqlite::Error) -> Error {
    map_sqlite_storage_error(STAGE, e)
}
fn json(e: serde_json::Error) -> Error {
    Error::config(STAGE, e.to_string())
}
pub(in crate::store_internal::sqlite) fn repair_derived(db: &Connection) -> Result<()> {
    db.execute("DELETE FROM bm_transcript_terms", [])
        .map_err(sql)?;
    db.execute("DELETE FROM bm_term_counts", []).map_err(sql)?;
    db.execute(
        "DELETE FROM bm_kv WHERE namespace IN (?1,?2,?3)",
        params![HEADS, STATES, MESSAGES],
    )
    .map_err(sql)?;
    let mut write = db
        .prepare_cached(archive_publication::PUT_JSON)
        .map_err(sql)?;
    let mut manifests = db
        .prepare_cached("SELECT key,value_json FROM bm_kv WHERE namespace=?1 ORDER BY key")
        .map_err(sql)?;
    let mut turns=db.prepare_cached("SELECT key,value_json FROM bm_kv WHERE namespace='conversation_transcript_turn' AND json_extract(value_json,'$.turn_phase.phase')='settled' AND json_extract(value_json,'$.key.memory_space_id')=?1 AND json_extract(value_json,'$.mounted_subject_id')=?2 AND json_extract(value_json,'$.key.channel_id')=?3 AND json_extract(value_json,'$.key.conversation_id')=?4 ORDER BY substr('00000000000000000000'||(value_json -> '$.turn_seq'),-20)").map_err(sql)?;
    let mut manifests = manifests
        .query([CONVERSATION_RECALL_MANIFEST_NAMESPACE])
        .map_err(sql)?;
    let mut rebuilt_turns = 0i64;
    while let Some(owner) = manifests.next().map_err(sql)? {
        let key: String = owner.get(0).map_err(sql)?;
        let raw: String = owner.get(1).map_err(sql)?;
        let manifest: ConversationRecallManifest = serde_json::from_str(&raw).map_err(json)?;
        manifest.validate()?;
        if manifest.physical_key != key {
            return Err(Error::config(
                STAGE,
                "conversation manifest stored at wrong address",
            ));
        }
        let mut records = turns
            .query(params![
                manifest.memory_space_id,
                manifest.mounted_subject_id,
                manifest.channel_id,
                manifest.conversation_id
            ])
            .map_err(sql)?;
        let mut catalog = CatalogAccumulator::default();
        while let Some(row) = records.next().map_err(sql)? {
            let address: String = row.get(0).map_err(sql)?;
            let raw: String = row.get(1).map_err(sql)?;
            let header: TranscriptTurnHeader = serde_json::from_str(&raw).map_err(json)?;
            header.validate_header()?;
            if TranscriptTurnHeader::storage_key_for(
                &header.key,
                &header.mounted_subject_id,
                &header.turn_id,
            ) != address
            {
                return Err(Error::config(STAGE, "transcript stored at wrong address"));
            }
            catalog.add_header(&header)?;
            rebuilt_turns += 1;
        }
        let head = catalog.finish(&manifest, manifest.revision)?;
        write
            .execute(params![
                HEADS,
                catalog_head_key(&head.key, &head.mounted_subject_id),
                serde_json::to_string(&head).map_err(json)?
            ])
            .map_err(sql)?;
    }
    let total: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM bm_kv WHERE namespace='conversation_transcript_turn' AND json_extract(value_json,'$.turn_phase.phase')='settled'",
            [],
            |r| r.get(0),
        )
        .map_err(sql)?;
    if rebuilt_turns != total {
        return Err(Error::config(STAGE, "orphan canonical transcript"));
    }
    // Deterministically rebuild/upgrade v32 message index rows from authoritative settled
    // `conversation_transcript_turn` + `conversation_transcript_item` + `conversation_transcript_blob`
    // so offline repair never wipes v32 search indexes and preserves BlobBacked long-text terms.
    rebuild_v32_message_index_rows(db, &mut write)?;
    for grouping in ["NULL AS channel,COUNT(*),SUM(active),SUM(active OR archived),SUM(owner_active),SUM(owner_active OR owner_archived) FROM bm_transcript_catalog GROUP BY space,subject",
        "channel,COUNT(*),SUM(active),SUM(active OR archived),SUM(owner_active),SUM(owner_active OR owner_archived) FROM bm_transcript_catalog GROUP BY space,subject,channel"] {
        let mut scopes=db.prepare(&format!("SELECT space,subject,{grouping}")).map_err(sql)?;
        let mut scopes=scopes.query([]).map_err(sql)?;
        while let Some(row)=scopes.next().map_err(sql)?{
            let count=|i:usize| row.get::<_,i64>(i).map_err(sql).map(|n|n as u64);
            let state=TranscriptCatalogState{memory_space_id:row.get(0).map_err(sql)?,mounted_subject_id:row.get(1).map_err(sql)?,channel_id:row.get(2).map_err(sql)?,revision:1,disclosed_revision:1,owner_active_count:count(6)?,owner_active_or_archived_count:count(7)?,entry_count:count(3)?,active_count:count(4)?,active_or_archived_count:count(5)?};
            write.execute(params![STATES,catalog_state_key(&state.memory_space_id,&state.mounted_subject_id,state.channel_id.as_deref()),serde_json::to_string(&state).map_err(json)?]).map_err(sql)?;
        }
    }
    let mut spaces = db
        .prepare("SELECT DISTINCT space FROM bm_transcript_catalog")
        .map_err(sql)?;
    let mut spaces = spaces.query([]).map_err(sql)?;
    while let Some(row) = spaces.next().map_err(sql)? {
        let space: String = row.get(0).map_err(sql)?;
        let ring =
            crate::store_internal::transcript_cursor::fresh_keyring(&space, current_unix_secs())?;
        write
            .execute(params![
                KEYS,
                keyring_key(&space),
                serde_json::to_string(&ring).map_err(json)?
            ])
            .map_err(sql)?;
    }
    Ok(())
}

fn rebuild_v32_message_index_rows(
    db: &Connection,
    write: &mut rusqlite::CachedStatement<'_>,
) -> Result<()> {
    use crate::store_internal::unified_transcript::{
        CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE, CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE,
        CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
    };
    use bm_core::budget::TranscriptGovernanceBudget;
    use bm_core::memory::{TranscriptItemRecord, TranscriptTurnHeader};

    let mut header_stmt = db
        .prepare_cached("SELECT value_json FROM bm_kv WHERE namespace=?1 ORDER BY key")
        .map_err(sql)?;
    let mut header_rows = header_stmt
        .query([CONVERSATION_TRANSCRIPT_TURN_NAMESPACE])
        .map_err(sql)?;
    let mut settled_headers = Vec::new();
    while let Some(row) = header_rows.next().map_err(sql)? {
        let raw: String = row.get(0).map_err(sql)?;
        let header: TranscriptTurnHeader = serde_json::from_str(&raw).map_err(json)?;
        header.validate_header()?;
        if !header.turn_phase.is_open() {
            settled_headers.push(header);
        }
    }
    drop(header_rows);
    drop(header_stmt);

    if settled_headers.is_empty() {
        return Ok(());
    }
    let repair_budget = TranscriptGovernanceBudget::for_profile(
        bm_core::feature_gate::ProfileId::ServerLinuxDevFull,
    );
    let mut item_stmt = db
        .prepare_cached(
            "SELECT value_json FROM bm_kv WHERE namespace=?1 AND key>=?2 AND key<=?3 ORDER BY key",
        )
        .map_err(sql)?;
    let mut blob_stmt = db
        .prepare_cached("SELECT value_blob FROM bm_blob WHERE namespace=?1 AND key=?2")
        .map_err(sql)?;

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
        let mut rows = item_stmt
            .query(params![
                CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE,
                start_key,
                end_key
            ])
            .map_err(sql)?;
        while let Some(r) = rows.next().map_err(sql)? {
            let raw: String = r.get(0).map_err(sql)?;
            let item: TranscriptItemRecord = serde_json::from_str(&raw).map_err(json)?;
            if item.turn_id == header.turn_id {
                item.validate_item()?;
                items.push(item);
            }
        }
        drop(rows);
        let msg_rows = MessageIndexRow::for_turn_header_and_items_with_blobs(
            header,
            &items,
            &repair_budget,
            |blob_key| {
                blob_stmt
                    .query_row(
                        params![CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE, blob_key],
                        |r| r.get::<_, Vec<u8>>(0),
                    )
                    .optional()
                    .map_err(sql)
            },
        )?;
        for msg in msg_rows {
            write
                .execute(params![
                    MESSAGES,
                    msg.key(),
                    serde_json::to_string(&msg).map_err(json)?
                ])
                .map_err(sql)?;
        }
    }
    Ok(())
}
