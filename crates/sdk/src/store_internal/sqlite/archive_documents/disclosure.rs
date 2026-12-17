use super::*;
use crate::store_internal::{
    perception::*, schema::RecallOwnerScopeBinding, snapshot::StoreSnapshotJsonDoc,
};
use sha2::{Digest, Sha256};

pub(super) fn project(
    graph: &Graph<'_>,
    visual: bool,
    checkpoint: &mut dyn FnMut() -> Result<()>,
) -> Result<()> {
    let work = graph.work;
    let cap = graph.capacity;
    validate_factual(graph, checkpoint)?;
    validate_visual(graph, visual, checkpoint)?;

    // Project even when private data is requested. The source graph uses
    // the original turn bytes and the disclosed graph uses the scrubbed turn.
    let mut redacted: bool = work
        .db()
        .query_row("SELECT EXISTS(SELECT 1 FROM omitted)", [], |r| r.get(0))
        .map_err(sql)?;
    work.db()
        .execute(
            "DELETE FROM bm_kv WHERE (namespace,key) IN (SELECT namespace,key FROM omitted)",
            [],
        )
        .map_err(sql)?;
    work.db()
        .execute(
            "DELETE FROM bm_kv WHERE namespace=?1",
            [transcript_query::TRANSCRIPT_QUERY_KEYRING_NAMESPACE],
        )
        .map_err(sql)?;
    // SELECT only turns with live learning material, selection receipts, or tool observations.
    // The common projection owns which fields may travel in a public SDK archive.
    {
        use crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE;
        let mut after_v33 = String::new();
        loop {
            let keys = {
                let mut q = work
                    .db()
                    .prepare_cached(
                        "SELECT key FROM bm_kv WHERE namespace='conversation_transcript_turn' AND key>?1
                         AND (json_type(value_json,'$.learning_evidence')='object'
                              OR json_type(value_json,'$.selection_receipt_id')='text'
                              OR json_array_length(value_json,'$.settled_summary.tool_observations')>0)
                         ORDER BY key LIMIT ?2",
                    )
                    .map_err(sql)?;
                let rows = q
                    .query_map(params![after_v33, page_size(cap) as i64], |r| r.get(0))
                    .map_err(sql)?;
                rows.collect::<rusqlite::Result<Vec<String>>>()
                    .map_err(sql)?
            };
            if keys.is_empty() {
                break;
            }
            for key in &keys {
                let raw = work
                    .get(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, key, cap)?
                    .ok_or_else(|| invalid("missing_turn"))?;
                let header: bm_core::memory::TranscriptTurnHeader = decode(raw)?;
                let shown = crate::public_procedural_turn_header_projection(&header);
                if shown != header {
                    work.put(
                        CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
                        key,
                        &serde_json::to_value(shown).map_err(json)?,
                    )?;
                    redacted = true;
                }
            }
            after_v33 = keys.last().unwrap().clone();
            checkpoint()?;
        }
    }
    visual_graph(graph, visual, true, checkpoint)?;
    stage_settled_v32_transcript_blobs(graph, checkpoint)?;
    if redacted {
        rebuild_recall(graph, checkpoint)?;
    }
    Ok(())
}

/// Drops any `conversation_transcript_item` rows whose parent turn is not settled in `work.db()`,
/// then stages all exclusive `conversation_transcript_blob` payloads referenced by retained items.
fn stage_settled_v32_transcript_blobs(
    graph: &Graph<'_>,
    checkpoint: &mut dyn FnMut() -> Result<()>,
) -> Result<()> {
    use crate::store_internal::unified_transcript::{
        CONVERSATION_META_NAMESPACE, CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE,
        CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE, CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
    };
    let work = graph.work;
    work.db()
        .execute(
            "DELETE FROM bm_kv WHERE namespace = ?1 AND NOT EXISTS (
                SELECT 1 FROM bm_kv t
                WHERE t.namespace = ?2
                  AND t.value_json ->> '$.key.memory_space_id' = bm_kv.value_json ->> '$.key.memory_space_id'
                  AND t.value_json ->> '$.mounted_subject_id' = bm_kv.value_json ->> '$.mounted_subject_id'
                  AND t.value_json ->> '$.key.channel_id' = bm_kv.value_json ->> '$.key.channel_id'
                  AND t.value_json ->> '$.key.conversation_id' = bm_kv.value_json ->> '$.key.conversation_id'
                  AND t.value_json ->> '$.turn_id' = bm_kv.value_json ->> '$.turn_id'
                  AND t.value_json ->> '$.turn_phase.phase' = 'settled'
            )",
            params![
                CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE,
                CONVERSATION_TRANSCRIPT_TURN_NAMESPACE
            ],
        )
        .map_err(sql)?;
    let mut meta_after = String::new();
    loop {
        let keys = work.keys(
            CONVERSATION_META_NAMESPACE,
            &meta_after,
            page_size(graph.capacity),
        )?;
        if keys.is_empty() {
            break;
        }
        for key in &keys {
            let Some(val) = work.get(CONVERSATION_META_NAMESPACE, key, graph.capacity)? else {
                continue;
            };
            let mut meta: bm_core::memory::ConversationMeta = decode(val)?;
            if meta.active_turn_id.is_some() || meta.last_turn_seq > meta.last_settled_turn_seq {
                let max_item_seq: i64 = work
                    .db()
                    .prepare_cached(
                        "SELECT coalesce(max(CAST(value_json ->> '$.last_item_seq' AS INTEGER)), 0)
                         FROM bm_kv
                         WHERE namespace = ?1
                           AND value_json ->> '$.key.memory_space_id' = ?2
                           AND value_json ->> '$.mounted_subject_id' = ?3
                           AND value_json ->> '$.key.channel_id' = ?4
                           AND value_json ->> '$.key.conversation_id' = ?5
                           AND value_json ->> '$.turn_phase.phase' = 'settled'",
                    )
                    .and_then(|mut s| {
                        s.query_row(
                            params![
                                CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
                                &meta.key.memory_space_id,
                                &meta.mounted_subject_id,
                                &meta.key.channel_id,
                                &meta.key.conversation_id
                            ],
                            |r| r.get(0),
                        )
                    })
                    .map_err(sql)?;
                meta.active_turn_id = None;
                meta.last_turn_seq = meta.last_settled_turn_seq;
                meta.last_item_seq = u64::try_from(max_item_seq.max(0)).unwrap_or(0);
                work.put(
                    CONVERSATION_META_NAMESPACE,
                    key,
                    &serde_json::to_value(&meta).map_err(json)?,
                )?;
            }
        }
        meta_after = keys.last().unwrap().clone();
        checkpoint()?;
    }
    let mut after = String::new();
    loop {
        let keys = work.keys(
            CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE,
            &after,
            page_size(graph.capacity),
        )?;
        if keys.is_empty() {
            break;
        }
        for key in &keys {
            let Some(val) =
                work.get(CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE, key, graph.capacity)?
            else {
                continue;
            };
            let item: bm_core::memory::TranscriptItemRecord = decode(val)?;
            for blob_key in item.owned_blob_keys() {
                let bytes = graph
                    .read(|db| {
                        cell::blob(
                            db,
                            CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE,
                            &blob_key,
                            graph.capacity.blob_max_bytes,
                            STAGE,
                        )
                    })?
                    .ok_or_else(|| invalid("missing_conversation_transcript_blob"))?;
                work.db()
                    .prepare_cached(
                        "INSERT OR REPLACE INTO bm_blob(namespace, key, value_blob) VALUES(?1, ?2, ?3)",
                    )
                    .and_then(|mut s| {
                        s.execute(params![
                            CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE,
                            &blob_key,
                            &bytes
                        ])
                    })
                    .map_err(sql)?;
            }
        }
        after = keys.last().unwrap().clone();
        checkpoint()?;
    }
    Ok(())
}

pub(super) fn validate_factual(
    graph: &Graph<'_>,
    checkpoint: &mut dyn FnMut() -> Result<()>,
) -> Result<()> {
    verify_factual::project(
        graph.work.db(),
        graph.capacity,
        graph.scope,
        graph.retained_revisions_per_owner,
        checkpoint,
    )
}

pub(super) fn rebuild_recall(
    graph: &Graph<'_>,
    checkpoint: &mut dyn FnMut() -> Result<()>,
) -> Result<()> {
    let (work, cap) = (graph.work, graph.capacity);
    for ns in graph
        .names
        .iter()
        .filter(|ns| transaction::is_recall_manifest(ns))
    {
        work.each_key(ns, cap, checkpoint, |key, value| {
            let doc = StoreSnapshotJsonDoc {
                namespace: ns.clone(),
                key: key.into(),
                value,
            };
            let projected = crate::disclosed_recall_manifest_document(&doc, |entries| {
                let mut projected = Vec::new();
                for entry in entries {
                    let next = match entry.kind {
                        RecallIndexAddressKind::Json => {
                            work.get(&entry.namespace, &entry.key, cap)?.map(|v| {
                                RecallIndexAddress::json(
                                    &entry.namespace,
                                    &entry.key,
                                    entry.revision,
                                    entry.updated_at,
                                    &v,
                                )
                            })
                        }
                        RecallIndexAddressKind::Blob => cell::blob(
                            work.db(),
                            &entry.namespace,
                            &entry.key,
                            cap.blob_max_bytes,
                            STAGE,
                        )?
                        .map(|v| {
                            RecallIndexAddress::blob(
                                &entry.namespace,
                                &entry.key,
                                entry.revision,
                                entry.updated_at,
                                &v,
                            )
                        }),
                    };
                    if let Some(next) = next {
                        projected.push(next?)
                    }
                }
                Ok(projected)
            })?;
            match projected {
                Some(value) if value != doc.value => work.put(ns, key, &value),
                None => work.remove(ns, key),
                _ => Ok(()),
            }
        })?;
    }
    work.each_key(
        schema::RECALL_OWNER_SCOPE_BINDING_NAMESPACE,
        cap,
        checkpoint,
        |key, value| {
            let binding: RecallOwnerScopeBinding = decode(value)?;
            binding.validate()?;
            let bytes = match binding.owner_kind.as_str() {
                "json" => work
                    .get(&binding.owner_namespace, &binding.owner_key, cap)?
                    .map(|v| serde_json::to_vec(&v))
                    .transpose()
                    .map_err(json)?,
                "blob" => cell::blob(
                    work.db(),
                    &binding.owner_namespace,
                    &binding.owner_key,
                    cap.blob_max_bytes,
                    STAGE,
                )?,
                _ => return Err(invalid("unknown_recall_owner_kind")),
            };
            let Some(bytes) = bytes else {
                return work.remove(schema::RECALL_OWNER_SCOPE_BINDING_NAMESPACE, key);
            };
            let digest = format!("sha256:{:x}", Sha256::digest(&bytes));
            if digest != binding.owner_content_sha256 {
                let shown = RecallOwnerScopeBinding::build(
                    &binding.memory_space_id,
                    &binding.mounted_subject_id,
                    &binding.owner_kind,
                    &binding.owner_namespace,
                    &binding.owner_key,
                    &digest,
                )?;
                work.put(
                    schema::RECALL_OWNER_SCOPE_BINDING_NAMESPACE,
                    key,
                    &serde_json::to_value(shown).map_err(json)?,
                )?;
            }
            Ok(())
        },
    )
}

pub(super) fn validate_visual(
    graph: &Graph<'_>,
    visual: bool,
    checkpoint: &mut dyn FnMut() -> Result<()>,
) -> Result<()> {
    visual_graph(graph, visual, false, checkpoint)
}

fn visual_graph(
    graph: &Graph<'_>,
    visual: bool,
    projected: bool,
    checkpoint: &mut dyn FnMut() -> Result<()>,
) -> Result<()> {
    let (work, cap) = (graph.work, graph.capacity);
    if !visual && !projected {
        for ns in perception_scope::NAMESPACES {
            work.each_key(ns, cap, checkpoint, |key, value| {
                if let Some(shown) = project_perception_semantic_archive_doc(ns, key, &value)? {
                    work.put(ns, key, &shown)?;
                }
                Ok(())
            })?;
        }
    }
    let owners = verify_perception::Sources::collect(work.db(), work.db(), cap, true, checkpoint)?;
    if projected {
        owners.visit(true, checkpoint, |_, key, image, check| {
            let value = image
                .state
                .json
                .get(&(PERCEPTION_EPISODE_NAMESPACE.into(), key.to_owned()))
                .ok_or_else(|| invalid("missing_visual_source_episode"))?;
            let episode: PerceptionEpisodeEvidenceV1 = decode(value.clone())?;
            let root = owners.expected(key, &episode, &image.state, check)?;
            work.put(
                PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE,
                key,
                &serde_json::to_value(root).map_err(json)?,
            )
        })?;
    }
    owners.visit(false, checkpoint, |ns, key, image, check| {
        validate_perception_graph_at(
            &image.state,
            Some((ns, key)),
            |identity, _| owners.count(identity),
            |key, ep, soul| owners.expected(key, ep, soul, check),
            |owner| {
                if !visual {
                    return Err(invalid("ordinary_archive_retained_visual_blob"));
                }
                if projected {
                    let payload = cell::blob(
                        work.db(),
                        PERCEPTION_MEDIA_NAMESPACE,
                        &owner.key,
                        cap.blob_max_bytes,
                        STAGE,
                    )?;
                    return verify_media_content(owner, payload.as_deref());
                }
                let payload = graph.read(|db| {
                    cell::blob(
                        db,
                        PERCEPTION_MEDIA_NAMESPACE,
                        &owner.key,
                        cap.blob_max_bytes,
                        STAGE,
                    )
                })?;
                verify_media_content(owner, payload.as_deref())?;
                let payload = payload.ok_or_else(|| invalid("missing_visual_blob"))?;
                work.db()
                    .prepare_cached("INSERT INTO bm_blob VALUES(?1,?2,?3)")
                    .and_then(|mut s| {
                        s.execute(params![PERCEPTION_MEDIA_NAMESPACE, owner.key, payload])
                    })
                    .map_err(sql)?;
                Ok(())
            },
        )?;
        if ns == PERCEPTION_EPISODE_NAMESPACE {
            let pair = image
                .state
                .json
                .into_iter()
                .filter(|((namespace, k), _)| {
                    k == key
                        && matches!(
                            namespace.as_str(),
                            PERCEPTION_EPISODE_NAMESPACE | PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE
                        )
                })
                .map(|((namespace, key), value)| StoreSnapshotJsonDoc {
                    namespace,
                    key,
                    value,
                })
                .collect::<Vec<_>>();
            scoped_visual_media_owners(graph.scope, &pair)?;
        }
        Ok(())
    })
}

pub(super) fn emit_transcript_blobs(
    graph: &Graph<'_>,
    emit: &mut dyn FnMut(ArchiveDataRow) -> Result<()>,
    checkpoint: &mut dyn FnMut() -> Result<()>,
) -> Result<()> {
    use crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE;
    let work = graph.work;
    let mut s = work
        .db()
        .prepare_cached("SELECT key FROM bm_blob WHERE namespace=?1 ORDER BY key")
        .map_err(sql)?;
    let mut rows = s
        .query([CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE])
        .map_err(sql)?;
    while let Some(row) = rows.next().map_err(sql)? {
        let key: String = row.get(0).map_err(sql)?;
        let value = cell::blob(
            work.db(),
            CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE,
            &key,
            graph.capacity.blob_max_bytes,
            STAGE,
        )?
        .ok_or_else(|| invalid("missing_disclosed_blob"))?;
        emit(ArchiveDataRow::Blob(StoreSnapshotBlob {
            namespace: CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE.into(),
            key,
            value,
        }))?;
        checkpoint()?;
    }
    Ok(())
}

pub(super) fn emit_media(
    graph: &Graph<'_>,
    emit: &mut dyn FnMut(ArchiveDataRow) -> Result<()>,
    checkpoint: &mut dyn FnMut() -> Result<()>,
) -> Result<()> {
    let work = graph.work;
    let mut s = work
        .db()
        .prepare_cached("SELECT key FROM bm_blob WHERE namespace=?1 ORDER BY key")
        .map_err(sql)?;
    let mut rows = s.query([PERCEPTION_MEDIA_NAMESPACE]).map_err(sql)?;
    while let Some(row) = rows.next().map_err(sql)? {
        let key: String = row.get(0).map_err(sql)?;
        let value = cell::blob(
            work.db(),
            PERCEPTION_MEDIA_NAMESPACE,
            &key,
            graph.capacity.blob_max_bytes,
            STAGE,
        )?
        .ok_or_else(|| invalid("missing_disclosed_blob"))?;
        emit(ArchiveDataRow::Blob(StoreSnapshotBlob {
            namespace: PERCEPTION_MEDIA_NAMESPACE.into(),
            key,
            value,
        }))?;
        checkpoint()?;
    }
    Ok(())
}
