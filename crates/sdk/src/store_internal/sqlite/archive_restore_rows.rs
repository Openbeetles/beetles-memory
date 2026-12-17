//! Materialize approved rows in an invisible new database. On completion the
//! same disclosure walk used by export must account for every incoming row.
use super::*;
use crate::store_internal::{
    message_index, perception, recall_index, schema, transcript_cursor, transcript_query,
    ArchiveDataRow, StoreScopedProjectionScope,
};

const STAGE: &str = "memory_space_archive_stream";

fn sql(error: rusqlite::Error) -> Error {
    map_transaction_error(STAGE, error)
}

fn reject(code: &'static str) -> Error {
    Error::config_code(STAGE, code)
}

fn consume(left: &mut usize, bytes: usize) -> Result<()> {
    *left = left
        .checked_sub(bytes)
        .ok_or_else(|| reject("document_batch_exceeds_import_budget"))?;
    Ok(())
}

pub(super) fn validate_private_doc(
    doc: &StoreSnapshotJsonDoc,
    scope: &StoreScopedProjectionScope,
    subject: &str,
) -> Result<()> {
    let ns = doc.namespace.as_str();
    if ns == crate::store_internal::platform::subject_authority::NAMESPACE
        || ns == transcript_query::TRANSCRIPT_QUERY_KEYRING_NAMESPACE
        || !schema::store_memory_space_archive_json_namespaces().any(|allowed| allowed == ns)
    {
        return Err(reject("forbidden_archive_document"));
    }
    crate::validate_public_procedural_archive_doc(doc)?;
    schema::admit_store_json_document(ns, &doc.key, &doc.value, STAGE)?;
    match ns {
        crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE
        | "conversation_transcript_attr"
        | "conversation_transcript_derived_ref" => {
            crate::store_internal::platform::validate_conversation_recall_owner_for_scope(
                ns,
                &doc.key,
                &doc.value,
                &scope.memory_space_id,
                subject,
            )?;
            if ns
                == crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE
                && doc
                    .value
                    .pointer("/turn_phase/phase")
                    .and_then(Value::as_str)
                    != Some("settled")
            {
                return Err(reject("open_turn_forbidden_in_archive"));
            }
        }
        recall_index::ARCHIVE_RECALL_ADDRESS_NAMESPACE
        | recall_index::CONVERSATION_RECALL_MANIFEST_NAMESPACE
        | recall_index::CONVERSATION_TRANSCRIPT_PAGE_NAMESPACE
        | recall_index::CONVERSATION_TRANSCRIPT_AUX_MANIFEST_NAMESPACE
        | transcript_query::TRANSCRIPT_CATALOG_HEAD_NAMESPACE
        | transcript_query::TRANSCRIPT_CATALOG_STATE_NAMESPACE
        | message_index::NAMESPACE
        | crate::store_internal::unified_transcript::CONVERSATION_META_NAMESPACE
        | crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE => {
            if !crate::store_internal::transaction::json_document_matches_scoped_projection(
                ns, &doc.key, &doc.value, scope,
            ) {
                return Err(reject("archive_document_outside_scope"));
            }
        }
        schema::RECALL_OWNER_SCOPE_BINDING_NAMESPACE => {
            // Its schema decoder has already checked the physical key and digest.
            if doc.value["memory_space_id"].as_str() != Some(scope.memory_space_id.as_str())
                || doc.value["mounted_subject_id"].as_str() != Some(subject)
            {
                return Err(reject("archive_binding_outside_scope"));
            }
        }
        // Other rows may acquire their exact owner only through a different
        // frame (including space-owned factual material). Prove those edges
        // on the whole staged graph prior to publication.
        _ => {}
    }
    Ok(())
}

impl SqliteStoreEngine {
    pub(crate) fn insert_archive_rows(
        &self,
        scope: &StoreScopedProjectionScope,
        rows: Vec<ArchiveDataRow>,
        admission: &StoreTransactionAdmission,
        staging_bytes: usize,
    ) -> Result<()> {
        let subject = scope
            .mounted_subject_id()
            .ok_or_else(|| reject("private_subject_required"))?;
        if rows.is_empty() {
            return Ok(());
        }
        let capacity = admission.operation_capacity();
        let db = self
            .connection
            .lock()
            .map_err(|e| Error::config(STAGE, e.to_string()))?;
        let mut tx = disk_capacity::WriteFence::new(&db)?.begin(sql)?;
        admission.validate_inside_engine_fence(self.capacity, &self.admission_authority)?;
        if rows.len() > capacity.kv_max_entries {
            return Err(reject("document_batch_exceeds_import_budget"));
        }
        let mut remaining = staging_bytes
            .min(capacity.snapshot_max_bytes)
            .min(capacity.import_max_bytes);
        let mut blob_remaining = capacity.blob_max_bytes;
        tx.reserve(|bytes, unit| admission.sqlite_growth_budget(bytes, unit))?;
        {
            let mut insert_json = tx.prepare_cached(
                "INSERT INTO bm_kv_rows(namespace,key,value_json) SELECT ?1,?2,?3 WHERE NOT EXISTS(SELECT 1 FROM bm_kv WHERE namespace=?1 AND key=?2)"
            ).map_err(sql)?;
            let mut insert_blob = tx.prepare_cached(
                "INSERT INTO bm_blob_rows(namespace,key,value_blob) SELECT ?1,?2,?3 WHERE NOT EXISTS(SELECT 1 FROM bm_blob WHERE namespace=?1 AND key=?2)"
            ).map_err(sql)?;
            for row in rows {
                let (namespace, key) = match &row {
                    ArchiveDataRow::Json(doc) => (&doc.namespace, &doc.key),
                    ArchiveDataRow::Blob(blob) => (&blob.namespace, &blob.key),
                };
                enforce_logical_key_budget(capacity, namespace, key, STAGE)?;
                consume(&mut remaining, namespace.len())?;
                consume(&mut remaining, key.len())?;
                let inserted = match row {
                    ArchiveDataRow::Json(doc) => {
                        consume(
                            &mut remaining,
                            crate::store_internal::transaction::serialized_len(&doc.value)?,
                        )?;
                        validate_private_doc(&doc, scope, subject)?;
                        let raw = serde_json::to_string(&doc.value)
                            .map_err(|e| Error::config(STAGE, e.to_string()))?;
                        insert_json.execute(params![doc.namespace, doc.key, raw])
                    }
                    ArchiveDataRow::Blob(blob) => {
                        consume(&mut remaining, blob.value.len())?;
                        consume(&mut blob_remaining, blob.value.len())?;
                        if !matches!(
                            blob.namespace.as_str(),
                            perception::PERCEPTION_MEDIA_NAMESPACE
                                | crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE
                        ) || !matches!(
                            schema::classify_store_blob_address(
                                &blob.namespace,
                                &blob.key,
                                Some(&blob.value)
                            )?,
                            schema::StoreAddressAdmission::Active(_)
                        ) {
                            return Err(reject("forbidden_archive_blob"));
                        }
                        insert_blob.execute(params![blob.namespace, blob.key, blob.value])
                    }
                }
                .map_err(sql)?;
                if inserted != 1 {
                    return Err(reject("duplicate_archive_address"));
                }
            }
        }
        store_root::advance(&tx)?;
        tx.commit(sql)?;
        Ok(())
    }

    pub(crate) fn verify_archive_rows(
        &self,
        scope: &StoreScopedProjectionScope,
        policy: crate::store_internal::ArchiveDocumentPolicy,
        workspace: &Path,
        expected: (u64, u64),
        admission: &StoreTransactionAdmission,
    ) -> Result<([u8; 16], u64)> {
        if scope.mounted_subject_id().is_none() {
            return Err(reject("private_subject_required"));
        }
        if !matches!(
            policy,
            crate::store_internal::ArchiveDocumentPolicy::Private { .. }
        ) && expected.1 != 0
        {
            return Err(reject("visual_media_not_requested"));
        }
        let stamp = self.prepare_restored_keyring(scope, expected, admission)?;
        let mut seen = (0u64, 0u64);
        self.visit_subject_archive_documents(
            &stamp,
            scope,
            admission.operation_capacity(),
            policy,
            workspace,
            &mut |row| {
                if !policy.visual() {
                    if let ArchiveDataRow::Blob(blob) = &row {
                        if blob.namespace == perception::PERCEPTION_MEDIA_NAMESPACE {
                            return Err(reject("visual_media_not_requested"));
                        }
                    }
                }
                self.require_stored_projection(&row)?;
                let counter = match row {
                    ArchiveDataRow::Json(_) => &mut seen.0,
                    ArchiveDataRow::Blob(_) => &mut seen.1,
                };
                *counter = counter
                    .checked_add(1)
                    .ok_or_else(|| reject("document_count_overflow"))?;
                Ok(())
            },
            &mut || Ok(()),
        )?;
        // The projection visits unique canonical addresses. Proving membership
        // for each and comparing both cardinalities excludes extra input rows.
        if seen != expected {
            return Err(reject("archive_contains_unreachable_documents"));
        }
        if self.archive_stamp()? != stamp {
            return Err(Error::conflict(
                STAGE,
                "restore target changed during scope validation",
            ));
        }
        Ok(stamp)
    }

    /// Learning owners and reverse edges cannot enter the archive. Each locally
    /// retained source must acquire its own empty reverse root before verify.
    pub(crate) fn rebuild_private_archive_source_roots(
        &self,
        scope: &StoreScopedProjectionScope,
        mut stamp: ([u8; 16], u64),
        mut admission: impl FnMut() -> Result<StoreTransactionAdmission>,
    ) -> Result<()> {
        for namespace in [
            schema::LONG_TERM_HEAD_MANIFEST_NAMESPACE,
            crate::store_internal::GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE,
        ] {
            let mut after = String::new();
            loop {
                let budget = admission()?;
                let capacity = budget.operation_capacity();
                let db = self
                    .connection
                    .lock()
                    .map_err(|e| Error::config(STAGE, e.to_string()))?;
                let mut tx = disk_capacity::WriteFence::new(&db)?.begin(sql)?;
                budget.validate_inside_engine_fence(self.capacity, &self.admission_authority)?;
                let root = store_root::read(&tx)?;
                if (root.id, root.generation) != stamp {
                    return Err(Error::conflict(
                        STAGE,
                        "restore target changed during dependency rebuild",
                    ));
                }
                let key = tx
                    .query_row(
                        "SELECT key FROM bm_kv WHERE namespace=?1 AND key>?2 ORDER BY key LIMIT 1",
                        params![namespace, after],
                        |row| row.get::<_, String>(0),
                    )
                    .optional()
                    .map_err(sql)?;
                let Some(key) = key else {
                    break;
                };
                let (size, value) = cell::json_with_size(
                    &tx,
                    namespace,
                    &key,
                    capacity.snapshot_max_bytes,
                    STAGE,
                    cell::VerificationImage::full,
                )?
                .ok_or_else(|| reject("absent_restore_source"))?;
                let transaction =
                    crate::store_internal::platform::scoped_projection_source::transaction_id(
                        scope,
                    );
                let local=crate::store_internal::procedural_feedback::source_dependents::private_restore_root(namespace,&value,
                    &scope.memory_space_id,&transaction,&mut cell::proof_reader(&tx,capacity.kv_max_entries.saturating_sub(1),
                        capacity.snapshot_max_bytes.saturating_sub(size+key.len()+namespace.len())))?;
                let raw = serde_json::to_string(&local)
                    .map_err(|e| Error::config(STAGE, e.to_string()))?;
                let mut room = capacity.import_max_bytes.min(capacity.snapshot_max_bytes);
                consume(
                    &mut room,
                    schema::PROCEDURAL_SOURCE_DEPENDENTS_NAMESPACE.len()
                        + local.physical_key.len()
                        + raw.len(),
                )?;
                tx.reserve(|bytes, unit| budget.sqlite_growth_budget(bytes, unit))?;
                tx.execute(
                    "INSERT INTO bm_kv(namespace,key,value_json) VALUES(?1,?2,?3)",
                    params![
                        schema::PROCEDURAL_SOURCE_DEPENDENTS_NAMESPACE,
                        local.physical_key,
                        raw
                    ],
                )
                .map_err(sql)?;
                store_root::advance(&tx)?;
                let next = store_root::read(&tx)?;
                tx.commit(sql)?;
                stamp = (next.id, next.generation);
                after = key;
            }
        }
        Ok(())
    }

    fn prepare_restored_keyring(
        &self,
        scope: &StoreScopedProjectionScope,
        expected: (u64, u64),
        admission: &StoreTransactionAdmission,
    ) -> Result<([u8; 16], u64)> {
        let db = self
            .connection
            .lock()
            .map_err(|e| Error::config(STAGE, e.to_string()))?;
        let mut tx = disk_capacity::WriteFence::new(&db)?.begin(sql)?;
        admission.validate_inside_engine_fence(self.capacity, &self.admission_authority)?;
        let before = store_root::read(&tx)?;
        // Local bootstrap records are not archive frames and are forbidden in
        // validate_private_doc. Count only rows received from the stream.
        let local_rows: i64 = tx
            .query_row(
                "SELECT count(*) FROM bm_kv WHERE namespace=?1",
                [crate::store_internal::platform::subject_authority::NAMESPACE],
                |r| r.get(0),
            )
            .map_err(sql)?;
        let local_rows =
            u64::try_from(local_rows).map_err(|_| reject("archive_document_counts_differ"))?;
        if (before.json_rows as u64).checked_sub(local_rows) != Some(expected.0)
            || before.blob_rows as u64 != expected.1
        {
            return Err(reject("archive_document_counts_differ"));
        }
        let needs_key: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM bm_kv WHERE namespace=?1)",
                [recall_index::CONVERSATION_RECALL_MANIFEST_NAMESPACE],
                |row| row.get(0),
            )
            .map_err(sql)?;
        if !needs_key {
            return Ok((before.id, before.generation));
        }
        tx.reserve(|bytes, unit| admission.sqlite_growth_budget(bytes, unit))?;
        let ring = transcript_cursor::fresh_keyring(&scope.memory_space_id, current_unix_secs())?;
        let key = transcript_query::keyring_key(&scope.memory_space_id);
        let raw = serde_json::to_string(&ring).map_err(|e| Error::config(STAGE, e.to_string()))?;
        tx.execute(
            "INSERT INTO bm_kv(namespace,key,value_json) VALUES(?1,?2,?3)",
            params![
                transcript_query::TRANSCRIPT_QUERY_KEYRING_NAMESPACE,
                key,
                raw
            ],
        )
        .map_err(sql)?;
        store_root::advance(&tx)?;
        let root = store_root::read(&tx)?;
        tx.commit(sql)?;
        Ok((root.id, root.generation))
    }

    fn require_stored_projection(&self, row: &ArchiveDataRow) -> Result<()> {
        let db = self
            .connection
            .lock()
            .map_err(|e| Error::config(STAGE, e.to_string()))?;
        let matches: bool = match row {
            ArchiveDataRow::Json(doc) => {
                let value = serde_json::to_string(&doc.value).map_err(|e| Error::config(STAGE, e.to_string()))?;
                db.prepare_cached(
                    "SELECT EXISTS(SELECT 1 FROM bm_kv WHERE namespace=?1 AND key=?2 AND value_json=?3)",
                ).map_err(sql)?.query_row(params![doc.namespace, doc.key, value], |r| r.get(0))
            }
            ArchiveDataRow::Blob(blob) => db.prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM bm_blob WHERE namespace=?1 AND key=?2 AND value_blob=?3)",
            ).map_err(sql)?.query_row(params![blob.namespace, blob.key, blob.value], |r| r.get(0)),
        }.map_err(sql)?;
        if !matches {
            return Err(reject("archive_row_differs_from_authorized_projection"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
