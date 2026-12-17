use super::*;
use crate::store_internal::{
    message_index::{MessageIndexRow, NAMESPACE as MESSAGES},
    platform::transcript_page,
    transcript_query::{
        catalog_head_key, catalog_state_key, CatalogAccumulator, TranscriptCatalogState,
        TRANSCRIPT_CATALOG_HEAD_NAMESPACE as HEADS, TRANSCRIPT_CATALOG_STATE_NAMESPACE as STATES,
    },
};
use bm_core::memory::{TranscriptAttrEnvelope, TranscriptReplayView};

pub(super) fn validate(
    graph: &Graph<'_>,
    checkpoint: &mut dyn FnMut() -> Result<()>,
) -> Result<()> {
    let work = graph.work;
    let cap = graph.capacity;
    let read = |ns: &str, k: &str| work.get(ns, k, cap);
    let mut after = String::new();
    let (mut heads, mut turns, mut messages) = (0_i64, 0_i64, 0_i64);
    loop {
        let keys = work.keys(
            CONVERSATION_RECALL_MANIFEST_NAMESPACE,
            &after,
            page_size(cap),
        )?;
        if keys.is_empty() {
            break;
        }
        for key in &keys {
            let manifest: ConversationRecallManifest = decode(
                read(CONVERSATION_RECALL_MANIFEST_NAMESPACE, key)?
                    .ok_or_else(|| invalid("missing_conversation"))?,
            )?;
            let conversation = ConversationKey::new(
                &manifest.memory_space_id,
                &manifest.channel_id,
                &manifest.conversation_id,
            )?;
            let catalog_key = catalog_head_key(&conversation, graph.subject);
            let catalog: ConversationCatalogHead =
                decode(read(HEADS, &catalog_key)?.ok_or_else(|| invalid("missing_catalog_head"))?)?;
            catalog.validate()?;
            if catalog.key != conversation || catalog.mounted_subject_id != graph.subject {
                return Err(invalid("foreign_catalog_head"));
            }
            let mut observed = CatalogAccumulator::default();
            for page in 0..manifest.page_count {
                let mut result = Ok(());
                transcript_page::visit_headers(
                    &manifest,
                    &conversation,
                    graph.subject,
                    page,
                    read,
                    |header| {
                        if result.is_ok() {
                            result = inspect_turn(&header, graph).map(|count| {
                                turns += 1;
                                messages += count;
                                observed.observe_header(&header);
                            });
                        }
                    },
                )?;
                result?;
                checkpoint()?;
            }
            let mut expected = observed.finish(&manifest, catalog.content_generation)?;
            expected.disclosed_revision = catalog.disclosed_revision;
            if expected != catalog {
                return Err(invalid("catalog_differs_from_disclosed_turns"));
            }
            heads += 1;
            let view = catalog.catalog_disclosure(TranscriptReplayView::HostUi);
            let owner = catalog.catalog_disclosure(TranscriptReplayView::RawOwnerOnly);
            for channel in [None, Some(conversation.channel_id.as_str())] {
                let state =
                    catalog_state_key(&conversation.memory_space_id, graph.subject, channel);
                work.db().prepare_cached("INSERT INTO catalog_totals VALUES(?1,1,?2,?3,?4,?5)
                    ON CONFLICT(key) DO UPDATE SET entries=entries+1,active=active+excluded.active,
                    archived=archived+excluded.archived,owner_active=owner_active+excluded.owner_active,
                    owner_archived=owner_archived+excluded.owner_archived")
                    .and_then(|mut s|s.execute(params![state,view.active.turn_count>0,
                        view.active.turn_count>0||view.archived.turn_count>0,owner.active.turn_count>0,
                        owner.active.turn_count>0||owner.archived.turn_count>0])).map_err(sql)?;
            }
        }
        after = keys.last().unwrap().clone();
        checkpoint()?;
    }
    let has_open_turn: bool = work
        .db()
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM bm_kv WHERE namespace='conversation_transcript_turn' AND value_json ->> '$.turn_phase.phase'!='settled')",
            [],
            |r| r.get(0),
        )
        .map_err(sql)?;
    if has_open_turn {
        return Err(invalid("open_turn_forbidden_in_archive"));
    }
    for (ns, count) in [
        (HEADS, heads),
        (
            crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
            turns,
        ),
        (MESSAGES, messages),
    ] {
        let actual: i64 = work
            .db()
            .query_row("SELECT count(*) FROM bm_kv WHERE namespace=?1", [ns], |r| {
                r.get(0)
            })
            .map_err(sql)?;
        if actual != count {
            return Err(invalid("orphan_or_missing_transcript_row"));
        }
    }
    work.each_key(STATES,cap,checkpoint,|key,value|{
        let state:TranscriptCatalogState=decode(value)?;
        state.validate(&graph.scope.memory_space_id,graph.subject,state.channel_id.as_deref())?;
        if catalog_state_key(&graph.scope.memory_space_id,graph.subject,state.channel_id.as_deref())!=key{
            return Err(invalid("misplaced_catalog_state"))
        }
        let observed:Option<[i64;5]>=work.db().query_row(
            "SELECT entries,active,archived,owner_active,owner_archived FROM catalog_totals WHERE key=?1",[key],
            |r|Ok([r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?])).optional().map_err(sql)?;
        if observed.map(|a|a.map(|v|v as u64))!=Some([state.entry_count,state.active_count,
            state.active_or_archived_count,state.owner_active_count,state.owner_active_or_archived_count]){
            return Err(invalid("catalog_scope_totals_mismatch"))
        }
        work.db().execute("DELETE FROM catalog_totals WHERE key=?1",[key]).map_err(sql)?;
        Ok(())
    })?;
    let missing: bool = work
        .db()
        .query_row("SELECT EXISTS(SELECT 1 FROM catalog_totals)", [], |r| {
            r.get(0)
        })
        .map_err(sql)?;
    if missing {
        return Err(invalid("missing_catalog_state"));
    }
    work.each_key(
        "conversation_transcript_attr",
        cap,
        checkpoint,
        |key, value| {
            let attr: TranscriptAttrEnvelope = decode(value.clone())?;
            attr.validate()?;
            transcript_page::verify_attr_membership(&attr, graph.subject, key, &value, read)
        },
    )?;
    work.each_key(
        "conversation_transcript_derived_ref",
        cap,
        checkpoint,
        |key, value| transcript_page::verify_derived_membership(key, &value, read),
    )
}

fn inspect_turn(header: &bm_core::memory::TranscriptTurnHeader, graph: &Graph<'_>) -> Result<i64> {
    use crate::store_internal::unified_transcript::{
        CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE, CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE,
    };
    use bm_core::budget::TranscriptGovernanceBudget;
    use bm_core::memory::TranscriptItemRecord;

    if !header.turn_phase.is_settled() {
        return Err(invalid("open_turn_forbidden_in_archive"));
    }
    let read = |ns: &str, k: &str| graph.work.get(ns, k, graph.capacity);
    transcript_page::verify_raw_deleted_header(
        header,
        |prefix, turn| {
            graph.work.db().query_row("SELECT EXISTS(SELECT 1 FROM bm_kv WHERE namespace='conversation_transcript_attr'
            AND key>=?1 AND key<?2 AND value_json ->> '$.target.turn_id'=?3)",params![prefix,format!("{prefix}g"),turn],|r|r.get(0)).map_err(sql)
        },
        read,
    )?;
    let mut items = Vec::new();
    if header.item_count > 0 && header.first_item_seq <= header.last_item_seq {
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
        let mut stmt = graph
            .work
            .db()
            .prepare_cached(
                "SELECT value_json FROM bm_kv WHERE namespace=?1 AND key>=?2 AND key<=?3 ORDER BY key",
            )
            .map_err(sql)?;
        let mut rows = stmt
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
    }
    let dev_full_budget = TranscriptGovernanceBudget::for_profile(
        bm_core::feature_gate::ProfileId::ServerLinuxDevFull,
    );
    let rows = MessageIndexRow::for_turn_header_and_items_with_blobs(
        header,
        &items,
        &dev_full_budget,
        |blob_key| {
            graph.read(|db| {
                cell::blob(
                    db,
                    CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE,
                    blob_key,
                    graph.capacity.blob_max_bytes,
                    STAGE,
                )
            })
        },
    )?;
    let count = rows.len() as i64;
    for expected in rows {
        let key = expected.key();
        let Some(raw) = read(MESSAGES, &key)? else {
            return Err(invalid("message_index_differs_from_canonical_turn"));
        };
        let actual: MessageIndexRow = decode(raw)?;
        actual
            .verify_against_expected(&expected)
            .map_err(|_| invalid("message_index_differs_from_canonical_turn"))?;
    }
    Ok(count)
}
