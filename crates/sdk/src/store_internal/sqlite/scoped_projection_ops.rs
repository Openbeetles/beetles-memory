use super::scoped_events::read_scope_events;
use super::*;
use crate::store_internal::scoped_projection_plan::{
    plan_scoped_projection_replace, ScopedProjectionBackendView,
};

struct SqliteScopedView<'a, 'conn> {
    tx: &'a rusqlite::Transaction<'conn>,
}

impl ScopedProjectionBackendView for SqliteScopedView<'_, '_> {
    fn get_json(&mut self, namespace: &str, key: &str) -> Result<Option<Value>> {
        self.tx
            .query_row(
                "SELECT value_json FROM bm_kv WHERE namespace = ?1 AND key = ?2",
                params![namespace, key],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(|error| map_transaction_error("store_scoped_projection", error))?
            .map(|raw| {
                serde_json::from_str(&raw)
                    .map_err(|error| Error::config("store_scoped_projection", error.to_string()))
            })
            .transpose()
    }

    fn json_exists(&mut self, namespace: &str, key: &str) -> Result<bool> {
        self.tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM bm_kv WHERE namespace = ?1 AND key = ?2)",
                params![namespace, key],
                |row| row.get(0),
            )
            .map_err(|error| map_transaction_error("store_scoped_projection", error))
    }

    fn load_actual_projection(
        &mut self,
        request: &crate::StoreScopedProjectionReplaceRequest,
        capacity: StoreCapacityBudget,
    ) -> Result<crate::StoreScopedProjection> {
        let projection_request = crate::StoreScopedProjectionRequest {
            scope: request.scope.clone(),
            json_namespaces: request.json_namespaces.clone(),
            include_events: false,
        };
        let scoped_json = read_scoped_json_exact(self.tx, &projection_request, capacity)?;
        let events =
            read_scope_events(self.tx, &request.scope, capacity, scoped_json.logical_bytes)?;
        super::super::platform::scoped_projection_source::actual_projection(
            request,
            capacity,
            &scoped_json.documents,
            &events,
        )
    }

    fn blob_len(&mut self, namespace: &str, key: &str) -> Result<Option<usize>> {
        self.tx
            .query_row(
                "SELECT length(value_blob) FROM bm_blob WHERE namespace = ?1 AND key = ?2",
                params![namespace, key],
                |row| row_get_usize(row, 0),
            )
            .optional()
            .map_err(|error| map_transaction_error("store_scoped_visual_media", error))
    }

    fn read_old_visual_blob(&mut self, key: &str) -> Result<Option<Vec<u8>>> {
        self.tx
            .query_row(
                "SELECT value_blob FROM bm_blob WHERE namespace = ?1 AND key = ?2",
                params![super::super::perception::PERCEPTION_MEDIA_NAMESPACE, key],
                |row| row.get(0),
            )
            .optional()
            .map_err(|error| map_transaction_error("store_scoped_visual_media", error))
    }

    fn event_id_exists(&mut self, event_id: &str) -> Result<bool> {
        self.tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM bm_event_log WHERE event_id = ?1)",
                params![event_id],
                |row| row.get(0),
            )
            .map_err(|error| map_transaction_error("store_scoped_projection", error))
    }

    fn whole_store_pre_usage(&self) -> Option<StoreBackendUsage> {
        None
    }
}

impl SqliteStoreEngine {
    pub(in crate::store_internal) fn replace_scoped_projection_internal(
        &self,
        request: &crate::StoreScopedProjectionReplaceRequest,
        media_blobs: Option<&[StoreSnapshotBlob]>,
        admission: &StoreTransactionAdmission,
    ) -> Result<crate::StoreScopedProjectionReplaceReport> {
        let connection = self
            .connection
            .lock()
            .map_err(|error| Error::config("store_scoped_projection", error.to_string()))?;
        let mut tx = disk_capacity::WriteFence::new(&connection)?
            .begin(|error| map_transaction_error("store_scoped_projection", error))?;
        admission.validate_inside_engine_fence(self.capacity, &self.admission_authority)?;
        tx.reserve(|bytes, unit| admission.sqlite_growth_budget(bytes, unit))?;

        let plan = {
            let mut view = SqliteScopedView { tx: &tx };
            plan_scoped_projection_replace(request, media_blobs, admission, &mut view)?
        };

        for (namespace, key) in &plan.deleted_json {
            tx.execute(
                "DELETE FROM bm_kv WHERE namespace = ?1 AND key = ?2",
                params![namespace, key],
            )
            .map_err(|error| map_transaction_error("store_scoped_projection", error))?;
        }
        for doc in &request.json_docs {
            let raw = serde_json::to_string(&doc.value)
                .map_err(|error| Error::config("store_scoped_projection", error.to_string()))?;
            tx.execute(
                "INSERT INTO bm_kv(namespace, key, value_json) VALUES (?1, ?2, ?3)",
                params![&doc.namespace, &doc.key, raw],
            )
            .map_err(|error| map_transaction_error("store_scoped_projection", error))?;
        }
        for doc in &plan.source_closure.documents {
            let raw = serde_json::to_string(&doc.value)
                .map_err(|error| Error::config("store_scoped_projection", error.to_string()))?;
            tx.execute(
                archive_publication::PUT_JSON,
                params![&doc.namespace, &doc.key, raw],
            )
            .map_err(|error| map_transaction_error("store_scoped_projection", error))?;
        }
        for event_id in &plan.deleted_event_ids {
            tx.execute(
                "DELETE FROM bm_event_log WHERE event_id = ?1",
                params![event_id],
            )
            .map_err(|error| map_transaction_error("store_scoped_projection", error))?;
        }
        for event in request.events.iter().chain(&plan.source_closure.events) {
            let raw = serialize_event(event)?;
            tx.execute(
                "INSERT INTO bm_event_log(event_id,event_json,protected) VALUES (?1,?2,?3)",
                params![
                    &event.event_id,
                    raw,
                    crate::store_internal::engine::event_is_protected_owner(event)
                ],
            )
            .map_err(|error| map_transaction_error("store_scoped_projection", error))?;
        }
        for (namespace, key) in &plan.deleted_blobs {
            tx.execute(
                "DELETE FROM bm_blob WHERE namespace = ?1 AND key = ?2",
                params![namespace, key],
            )
            .map_err(|error| map_transaction_error("store_scoped_visual_media", error))?;
        }
        for blob in &plan.incoming_blobs {
            tx.execute(
                "INSERT INTO bm_blob(namespace, key, value_blob) VALUES (?1, ?2, ?3)",
                params![&blob.namespace, &blob.key, &blob.value],
            )
            .map_err(|error| map_transaction_error("store_scoped_visual_media", error))?;
        }
        let usage = if admission.has_sqlite_growth_sample() {
            StoreBackendUsage {
                kv_entries: request
                    .json_docs
                    .len()
                    .saturating_add(plan.source_closure.documents.len())
                    .saturating_add(plan.incoming_blobs.len()),
                blob_bytes: plan.incoming_blobs.iter().map(|b| b.value.len()).sum(),
                event_count: request
                    .events
                    .len()
                    .saturating_add(plan.source_closure.events.len()),
            }
        } else {
            store_root::usage(&tx)?
        };
        validate_scoped_projection_post_image(
            admission,
            request,
            usage.kv_entries,
            [usage.blob_bytes],
            std::iter::empty(),
            usage.event_count,
        )?;
        store_root::advance(&tx)?;
        tx.commit(|error| map_transaction_error("store_scoped_projection", error))?;
        Ok(crate::StoreScopedProjectionReplaceReport {
            admission_report_id: admission.report_id().to_string(),
            deleted_json: plan.deleted_json.len(),
            inserted_json: request.json_docs.len(),
            deleted_events: plan.deleted_event_ids.len(),
            inserted_events: request.events.len(),
        })
    }
}

impl SqliteStoreEngine {
    pub(super) fn read_scoped_projection_internal(
        &self,
        request: &crate::StoreScopedProjectionRequest,
        capacity: StoreCapacityBudget,
        include_visual_media: bool,
        include_transcript_blobs: bool,
    ) -> Result<super::super::engine::StoreScopedVisualMediaProjection> {
        let mut connection = self
            .connection
            .lock()
            .map_err(|error| Error::config("store_scoped_projection", error.to_string()))?;
        let tx = connection
            .savepoint()
            .map_err(|error| map_transaction_error("store_scoped_projection", error))?;
        let scoped_json = read_scoped_json_exact(&tx, request, capacity)?;
        let events = if request.include_events {
            read_scope_events(&tx, &request.scope, capacity, scoped_json.logical_bytes)?
        } else {
            Vec::new()
        };
        let projection = crate::store_internal::transaction::read_scoped_projection_from_parts(
            request,
            capacity,
            &scoped_json.documents,
            &events,
        )?;
        let tx_blobs = if include_transcript_blobs {
            super::super::unified_transcript::collect_settled_v32_transcript_blobs_under_fence(
                &projection.json_docs,
                capacity,
                |key, remaining| {
                    let length: Option<usize> = tx
                        .query_row(
                            "SELECT length(value_blob) FROM bm_blob WHERE namespace = ?1 AND key = ?2",
                            params![
                                super::super::unified_transcript::CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE,
                                key
                            ],
                            |row| row_get_usize(row, 0),
                        )
                        .optional()
                        .map_err(|error| {
                            map_transaction_error("store_scoped_transcript_blob", error)
                        })?;
                    if length.is_some_and(|length| length > remaining) {
                        return Err(Error::config(
                            "store_scoped_transcript_blob",
                            "selected transcript blob exceeds pinned read budget",
                        ));
                    }
                    let value: Option<Vec<u8>> = tx
                        .query_row(
                            "SELECT value_blob FROM bm_blob WHERE namespace = ?1 AND key = ?2",
                            params![
                                super::super::unified_transcript::CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE,
                                key
                            ],
                            |row| row.get(0),
                        )
                        .optional()
                        .map_err(|error| {
                            map_transaction_error("store_scoped_transcript_blob", error)
                        })?;
                    if value.as_ref().is_some_and(|bytes| bytes.len() > remaining) {
                        return Err(Error::config(
                            "store_scoped_transcript_blob",
                            "selected transcript blob exceeds pinned read budget",
                        ));
                    }
                    Ok(value)
                },
            )?
        } else {
            Vec::new()
        };
        let tx_blob_bytes = tx_blobs.iter().map(|blob| blob.value.len()).sum::<usize>();
        let mut visual_capacity = capacity;
        visual_capacity.blob_max_bytes = capacity.blob_max_bytes.saturating_sub(tx_blob_bytes);
        let mut result = if include_visual_media {
            super::super::engine::collect_scoped_visual_media_under_fence(
                projection,
                visual_capacity,
                |key, remaining| {
                    let length: Option<usize> = tx
                        .query_row(
                            "SELECT length(value_blob) FROM bm_blob WHERE namespace = ?1 AND key = ?2",
                            params![super::super::perception::PERCEPTION_MEDIA_NAMESPACE, key],
                            |row| row_get_usize(row, 0),
                        )
                        .optional()
                        .map_err(|error| map_transaction_error("store_scoped_visual_media", error))?;
                    if length.is_some_and(|length| length > remaining) {
                        return Err(Error::config(
                            "store_scoped_visual_media",
                            "selected media bytes exceed pinned read budget",
                        ));
                    }
                    let value: Option<Vec<u8>> = tx
                        .query_row(
                            "SELECT value_blob FROM bm_blob WHERE namespace = ?1 AND key = ?2",
                            params![super::super::perception::PERCEPTION_MEDIA_NAMESPACE, key],
                            |row| row.get(0),
                        )
                        .optional()
                        .map_err(|error| {
                            map_transaction_error("store_scoped_visual_media", error)
                        })?;
                    if value.as_ref().is_some_and(|bytes| bytes.len() > remaining) {
                        return Err(Error::config(
                            "store_scoped_visual_media",
                            "selected media bytes exceed pinned read budget",
                        ));
                    }
                    Ok(value)
                },
            )?
        } else {
            super::super::engine::StoreScopedVisualMediaProjection {
                projection,
                blobs: Vec::new(),
            }
        };
        result.blobs.extend(tx_blobs);
        tx.commit()
            .map_err(|error| map_transaction_error("store_scoped_projection", error))?;
        Ok(result)
    }
}
