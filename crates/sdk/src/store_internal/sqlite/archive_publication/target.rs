//! Compare the candidate against the mounted subject's authorized projection.
//! Keep private learning evidence and report omitted canonical turns precisely.
use super::*;
use crate::store_internal::{perception, recall_index, schema, transcript_query, ArchiveDataRow};
use bm_core::memory::{ProceduralFeedbackJobV2, TranscriptLifecycleState, TranscriptTurnHeader};

fn typed(error: crate::MemorySpaceImportConflict) -> Error {
    Error::Other {
        stage: "memory_space_import",
        source: Box::new(error),
    }
}

pub(super) fn can_replace(ns: &str) -> bool {
    crate::store_internal::transaction::is_recall_manifest(ns)
        || matches!(
            ns,
            "conversation_transcript_attr"
                | "conversation_transcript_derived_ref"
                | schema::RECALL_OWNER_SCOPE_BINDING_NAMESPACE
                | recall_index::ARCHIVE_RECALL_ADDRESS_NAMESPACE
                | transcript_query::TRANSCRIPT_CATALOG_HEAD_NAMESPACE
                | transcript_query::TRANSCRIPT_CATALOG_STATE_NAMESPACE
                | crate::store_internal::message_index::NAMESPACE
                | crate::store_internal::unified_transcript::CONVERSATION_META_NAMESPACE
                | crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE
        )
}

pub(super) fn protect_turn(old: Value, incoming: &Value) -> Result<String> {
    let actual: TranscriptTurnHeader =
        serde_json::from_value(old).map_err(|e| Error::config(STAGE, e.to_string()))?;
    actual.validate_header()?;
    let input: TranscriptTurnHeader = bm_core::compact_runtime::json::from_value_ref(&incoming)
        .map_err(|e| Error::config(STAGE, e.to_string()))?;
    if input != crate::public_procedural_turn_header_projection(&actual) {
        return Err(typed(
            crate::MemorySpaceImportConflict::ExistingTranscriptDiffers,
        ));
    }
    serde_json::to_string(
        &serde_json::to_value(actual).map_err(|e| Error::config(STAGE, e.to_string()))?,
    )
    .map_err(|e| Error::config(STAGE, e.to_string()))
}

pub(super) fn validate_visual_rows(
    engine: &SqliteStoreEngine,
    id: i64,
    scope: &StoreScopedProjectionScope,
    expected: Stamp,
    capacity: StoreCapacityBudget,
) -> Result<()> {
    let ns = perception::PERCEPTION_EPISODE_NAMESPACE;
    let historical = perception::PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE;
    let mut after = String::new();
    loop {
        let next=engine.read_at_target_stamp(&expected,scope,|db|{
            let key:Option<String>=db.prepare_cached("SELECT key FROM bm_kv_rows WHERE born=?1 AND namespace=?2 AND key>?3 ORDER BY key LIMIT 1").map_err(sql)?
                .query_row(params![id,ns,after],|r|r.get(0)).optional().map_err(sql)?;
            let Some(key)=key else{return Ok(None)};
            let mut docs=Vec::with_capacity(2);
            let mut room=capacity.snapshot_max_bytes;
            for name in [ns,historical]{
                let value=candidate(db,id,name,&key,room)?.ok_or_else(||Error::config_code(STAGE,"historical_visual_authority_missing"))?;
                room=room.saturating_sub(crate::store_internal::transaction::serialized_len(&value)?);
                docs.push(StoreSnapshotJsonDoc{namespace:name.into(),key:key.clone(),value});
            }
            let request=crate::StoreScopedProjectionReplaceRequest{scope:scope.clone(),json_namespaces:Vec::new(),json_docs:docs,events:Vec::new(),preserve_protected_owner_state:true,source_closure:None};
            crate::store_internal::transaction::validate_visual_archive_import_against_live(&request,|ns,key|{
                let doc=super::super::cell::json(db,ns,key,room,STAGE)?;
                if let Some(v)=&doc{room=room.saturating_sub(crate::store_internal::transaction::serialized_len(v)?);}
                Ok(doc)
            })?;
            Ok(Some(key))
        })?;
        let Some(key) = next else { return Ok(()) };
        after = key;
    }
}

pub(super) fn candidate(
    db: &Connection,
    id: i64,
    ns: &str,
    key: &str,
    cap: usize,
) -> Result<Option<Value>> {
    let mut q=db.prepare_cached("SELECT CASE WHEN octet_length(value_json)<=?4 THEN value_json END FROM bm_kv_rows WHERE born=?1 AND namespace=?2 AND key=?3").map_err(sql)?;
    let value: Option<Option<String>> = q
        .query_row(
            params![id, ns, key, i64::try_from(cap).unwrap_or(i64::MAX)],
            |r| r.get(0),
        )
        .optional()
        .map_err(sql)?;
    match value {
        None => Ok(None),
        Some(Some(raw)) => serde_json::from_str(&raw)
            .map(Some)
            .map_err(|e| Error::config(STAGE, e.to_string())),
        Some(None) => Err(store_budget_error(
            "archive document exceeds the retained row working set",
        )),
    }
}

#[derive(Default)]
pub(super) struct Checked {
    pub(super) seen: (i64, i64),
    omitted: usize,
    unsupported: bool,
    pub(super) rebind: bool,
}

pub(super) enum TargetEdit {
    Withdraw { namespace: String, key: String },
    PreserveRaw { namespace: String, key: String },
}

impl Checked {
    pub(super) fn inspect(
        &mut self,
        db: &Connection,
        id: i64,
        scope: &StoreScopedProjectionScope,
        row: ArchiveDataRow,
        cap: usize,
        public: bool,
    ) -> Result<Option<TargetEdit>> {
        let doc = match row {
            ArchiveDataRow::Blob(blob) => {
                let present:bool=db.prepare_cached("SELECT EXISTS(SELECT 1 FROM bm_blob_rows WHERE born=?1 AND namespace=?2 AND key=?3)").map_err(sql)?
                    .query_row(params![id,blob.namespace,blob.key],|r|r.get(0)).map_err(sql)?;
                if present {
                    self.seen.1 += 1;
                } else {
                    self.unsupported = true;
                }
                return Ok(None);
            }
            ArchiveDataRow::Json(doc) => doc,
        };
        let ns = &doc.namespace;
        let staged = candidate(db, id, ns, &doc.key, cap)?;
        if ns == crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE {
            let raw = super::super::cell::json(db, ns, &doc.key, cap, STAGE)?
                .ok_or_else(super::documents::target_conflict)?;
            let actual: TranscriptTurnHeader =
                serde_json::from_value(raw).map_err(|e| Error::config(STAGE, e.to_string()))?;
            if staged.is_none() {
                if actual.learning_evidence.is_some()
                    || actual.lifecycle_state == TranscriptLifecycleState::RawDeleted
                    || retained(db, &actual, cap)?
                {
                    return Err(typed(
                        crate::MemorySpaceImportConflict::ProtectedTranscriptSourceMissing,
                    ));
                }
                self.omitted += 1;
            } else {
                self.seen.0 += 1;
                self.rebind |= crate::public_procedural_turn_header_projection(&actual) != actual;
            }
            return Ok(None);
        }
        if public {
            // An authorized projection may omit private members of a shared root.
            // An identical public image must carry the target's complete native root.
            let raw = super::super::cell::json(db, ns, &doc.key, cap, STAGE)?
                .ok_or_else(super::documents::target_conflict)?;
            if raw != doc.value {
                return match staged {
                    Some(incoming) if incoming == doc.value => {
                        self.seen.0 += 1;
                        Ok(Some(TargetEdit::PreserveRaw {
                            namespace: doc.namespace,
                            key: doc.key,
                        }))
                    }
                    Some(_) => Err(super::documents::target_conflict()),
                    None => Ok(None),
                };
            }
        }
        if let Some(staged) = staged {
            self.seen.0 += 1;
            if staged != doc.value && !can_replace(ns) {
                self.unsupported = true
            }
            return Ok(None);
        }
        let policy = crate::StoreScopedProjectionReplaceRequest {
            scope: scope.clone(),
            json_docs: Vec::new(),
            json_namespaces: Vec::new(),
            events: Vec::new(),
            preserve_protected_owner_state: true,
            source_closure: None,
        };
        if crate::store_internal::engine::json_document_is_preserved_by_scoped_projection(
            ns, &doc.value, &policy,
        )? {
            return Ok(None);
        }
        if can_replace(ns) {
            self.seen.0 += 1;
            return Ok(Some(TargetEdit::Withdraw {
                namespace: doc.namespace,
                key: doc.key,
            }));
        }
        self.unsupported = true;
        Ok(None)
    }

    pub(super) fn complete(&self, scope: &StoreScopedProjectionScope) -> Result<()> {
        if self.omitted > 0 {
            let archive = crate::MemoryArchiveScope::subject(
                &scope.memory_space_id,
                scope
                    .mounted_subject_id()
                    .ok_or_else(super::documents::target_conflict)?,
            )?;
            return Err(typed(
                crate::MemorySpaceImportConflict::TranscriptTurnsOmitted {
                    scope: archive,
                    turn_count: self.omitted,
                },
            ));
        }
        if self.unsupported {
            return Err(super::documents::target_conflict());
        }
        Ok(())
    }
}

fn retained(db: &Connection, turn: &TranscriptTurnHeader, cap: usize) -> Result<bool> {
    // Use literal namespace='procedural_feedback_jobs' so SQLite statically hits partial index bm_procedural_feedback_jobs_scope.
    let job:Option<Option<String>>=db.prepare_cached("SELECT CASE WHEN octet_length(value_json)<=?6 THEN value_json END FROM bm_kv WHERE namespace='procedural_feedback_jobs' AND
        value_json ->> '$.work.kind'='feedback' AND value_json ->> '$.work.source.identity.memory_space_id'=?1 AND
        value_json ->> '$.work.source.identity.mounted_subject_id'=?2 AND value_json ->> '$.work.source.identity.channel_id'=?3 AND
        value_json ->> '$.work.source.identity.conversation_id'=?4 AND value_json ->> '$.work.source.identity.turn_id'=?5 LIMIT 1")
        .map_err(sql)?.query_row(params![turn.key.memory_space_id,turn.mounted_subject_id,turn.key.channel_id,turn.key.conversation_id,turn.turn_id,i64::try_from(cap).unwrap_or(i64::MAX)],|r|r.get(0)).optional().map_err(sql)?;
    if let Some(raw) = job {
        let raw = raw.ok_or_else(|| {
            store_budget_error("retained feedback job exceeds the archive working set")
        })?;
        serde_json::from_str::<ProceduralFeedbackJobV2>(&raw)
            .map_err(|e| Error::config(STAGE, e.to_string()))?
            .validate()?;
        return Ok(true);
    }
    Ok(false)
}
