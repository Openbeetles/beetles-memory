use super::*;
use crate::store_internal::scoped_projection_plan::{
    plan_scoped_projection_replace, ScopedProjectionBackendView,
};
use crate::store_internal::{engine, perception, transaction};

struct InMemoryScopedView<'a> {
    state: &'a InMemoryStoreEngineState,
    memory: &'a mut MemoryAdmission,
    count_whole_store: bool,
}

impl ScopedProjectionBackendView for InMemoryScopedView<'_> {
    fn get_json(&mut self, namespace: &str, key: &str) -> Result<Option<Value>> {
        let value = self.state.json.get(&(namespace.into(), key.into()));
        if let Some(value) = value {
            self.memory.charge_read(json_row(namespace, key, value))?;
        }
        Ok(value.cloned())
    }

    fn json_exists(&mut self, namespace: &str, key: &str) -> Result<bool> {
        Ok(self
            .state
            .json
            .contains_key(&(namespace.into(), key.into())))
    }

    fn load_actual_projection(
        &mut self,
        request: &crate::StoreScopedProjectionReplaceRequest,
        capacity: StoreCapacityBudget,
    ) -> Result<crate::StoreScopedProjection> {
        let scoped_addresses = transaction::scoped_projection_json_addresses_with_admission(
            &request.json_namespaces,
            &self.state.json,
            &request.scope,
            capacity,
            |(namespace, key), value, usage| {
                let row = json_row(namespace, key, value);
                match usage {
                    transaction::ScopedRowUse::Inspect => {
                        self.memory.check_scratch(row.saturating_mul(4))
                    }
                    transaction::ScopedRowUse::Retain => self.memory.charge_scoped_row(row, value),
                }
            },
        )?;
        for event in &self.state.events {
            if transaction::event_matches_scoped_projection(event, &request.scope) {
                self.memory.charge_scoped_row(event_row(event), event)?;
            }
        }
        transaction::scoped_projection_from_addresses(
            &request.scope,
            true,
            capacity,
            &self.state.json,
            &self.state.events,
            scoped_addresses,
        )
    }

    fn blob_len(&mut self, namespace: &str, key: &str) -> Result<Option<usize>> {
        Ok(self
            .state
            .blobs
            .get(&(namespace.into(), key.into()))
            .map(Vec::len))
    }

    fn read_old_visual_blob(&mut self, key: &str) -> Result<Option<Vec<u8>>> {
        let stored = self
            .state
            .blobs
            .get(&(perception::PERCEPTION_MEDIA_NAMESPACE.into(), key.into()));
        if let Some(blob) = stored {
            self.memory.charge_read(blob_row(
                perception::PERCEPTION_MEDIA_NAMESPACE,
                key,
                blob.capacity(),
            ))?;
        }
        Ok(stored.cloned())
    }

    fn event_id_exists(&mut self, event_id: &str) -> Result<bool> {
        Ok(self.state.event_ids.contains(event_id))
    }

    fn whole_store_pre_usage(&self) -> Option<StoreBackendUsage> {
        self.count_whole_store.then(|| StoreBackendUsage {
            kv_entries: self.state.json.len().saturating_add(self.state.blobs.len()),
            blob_bytes: self.state.ledger.blob_bytes,
            event_count: self.state.events.len(),
        })
    }
}

impl InMemoryStoreEngine {
    pub(super) fn read_scoped_projection_internal(
        &self,
        request: &crate::StoreScopedProjectionRequest,
        capacity: StoreCapacityBudget,
        include_visual_media: bool,
        include_transcript_blobs: bool,
    ) -> Result<engine::StoreScopedVisualMediaProjection> {
        let state = self.lock_state("store_scoped_projection")?;
        let projection =
            read_scoped_projection_from_parts(request, capacity, &state.json, &state.events)?;
        let tx_blobs = if include_transcript_blobs {
            crate::store_internal::unified_transcript::collect_settled_v32_transcript_blobs_under_fence(
                &projection.json_docs,
                capacity,
                |key, remaining| {
                    let Some(blob) = state.blobs.get(&(
                        crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE.into(),
                        key.into(),
                    )) else {
                        return Ok(None);
                    };
                    if blob.len() > remaining {
                        return Err(crate::store_budget_error(
                            "selected transcript blobs exceed pinned read budget",
                        ));
                    }
                    Ok(Some(blob.clone()))
                },
            )?
        } else {
            Vec::new()
        };
        let tx_blob_bytes = tx_blobs.iter().map(|b| b.value.len()).sum::<usize>();
        let mut visual_capacity = capacity;
        visual_capacity.blob_max_bytes = capacity.blob_max_bytes.saturating_sub(tx_blob_bytes);
        let mut selected = if include_visual_media {
            engine::collect_scoped_visual_media_under_fence(
                projection,
                visual_capacity,
                |key, remaining| {
                    let Some(blob) = state
                        .blobs
                        .get(&(perception::PERCEPTION_MEDIA_NAMESPACE.into(), key.into()))
                    else {
                        return Ok(None);
                    };
                    if blob.len() > remaining {
                        return Err(crate::store_budget_error(
                            "selected visual media exceeds pinned read budget",
                        ));
                    }
                    Ok(Some(blob.clone()))
                },
            )?
        } else {
            engine::StoreScopedVisualMediaProjection {
                projection,
                blobs: Vec::new(),
            }
        };
        selected.blobs.extend(tx_blobs);
        Ok(selected)
    }

    pub(super) fn replace_scoped_projection_internal(
        &self,
        request: &crate::StoreScopedProjectionReplaceRequest,
        media_blobs: Option<&[StoreSnapshotBlob]>,
        admission: &StoreTransactionAdmission,
    ) -> Result<crate::StoreScopedProjectionReplaceReport> {
        let mut state = self.lock_state("store_scoped_projection")?;
        state.require_outside_turn_batch()?;
        admission.validate_inside_engine_fence(self.capacity, &self.admission_authority)?;
        let mut memory = MemoryAdmission::begin(&state, admission.memory_sample)?;
        memory.charge_scope_metadata(request)?;
        let closure = request.source_closure.as_deref();
        for doc in request
            .json_docs
            .iter()
            .chain(closure.into_iter().flat_map(|c| c.derived_documents()))
        {
            memory.charge_scoped_row(json_row(&doc.namespace, &doc.key, &doc.value), doc)?;
        }
        for event in request
            .events
            .iter()
            .chain(closure.into_iter().flat_map(|c| c.derived_events()))
        {
            memory.charge_scoped_row(event_row(event), event)?;
        }
        for blob in media_blobs.into_iter().flatten() {
            memory.charge_read(blob_row(&blob.namespace, &blob.key, blob.value.capacity()))?;
        }
        let count_whole_store = memory_usage::count_whole_store(admission.memory_sample);
        let plan = {
            let mut view = InMemoryScopedView {
                state: &state,
                memory: &mut memory,
                count_whole_store,
            };
            plan_scoped_projection_replace(request, media_blobs, admission, &mut view)?
        };
        if !count_whole_store {
            validate_scoped_projection_post_image(
                admission,
                request,
                request
                    .json_docs
                    .len()
                    .saturating_add(plan.source_closure.documents.len())
                    .saturating_add(plan.incoming_blobs.len()),
                [0],
                plan.incoming_blobs.iter().map(|blob| blob.value.len()),
                request
                    .events
                    .len()
                    .saturating_add(plan.source_closure.events.len()),
            )?;
        }
        let next_whole_store_events = state
            .events
            .len()
            .saturating_sub(plan.deleted_event_ids.len())
            .saturating_add(request.events.len())
            .saturating_add(plan.source_closure.events.len());
        memory.charge_index_splits(
            &state,
            request
                .json_docs
                .len()
                .saturating_add(plan.source_closure.documents.len()),
            plan.incoming_blobs.len(),
            request
                .events
                .len()
                .saturating_add(plan.source_closure.events.len()),
        )?;
        memory.reserve_events(&mut state, next_whole_store_events)?;
        for address in &plan.deleted_blobs {
            state.delete_blob_record(address);
        }
        for blob in plan.incoming_blobs {
            state.put_blob_record((blob.namespace, blob.key), blob.value);
        }
        for address in &plan.deleted_json {
            state.delete_json(address);
        }
        let InMemoryStoreEngineState {
            events,
            event_ids,
            ledger,
            ..
        } = &mut *state;
        events.retain(|event| {
            if plan.deleted_event_ids.contains(&event.event_id) {
                ledger.rows = ledger.rows.saturating_sub(event_row(event));
                event_ids.remove(&event.event_id);
                return false;
            }
            true
        });
        for doc in request
            .json_docs
            .iter()
            .chain(&plan.source_closure.documents)
        {
            state.put_json((doc.namespace.clone(), doc.key.clone()), doc.value.clone());
        }
        for event in request
            .events
            .iter()
            .cloned()
            .chain(plan.source_closure.events)
        {
            state.push_event(event);
        }
        memory.finish(&mut state);
        Ok(crate::StoreScopedProjectionReplaceReport {
            admission_report_id: admission.report_id().to_string(),
            deleted_json: plan.deleted_json.len(),
            inserted_json: request.json_docs.len(),
            deleted_events: plan.deleted_event_ids.len(),
            inserted_events: request.events.len(),
        })
    }
}
