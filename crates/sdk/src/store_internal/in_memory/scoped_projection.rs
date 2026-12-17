use super::*;
use crate::store_internal::{engine, perception, platform, transaction};

impl InMemoryStoreEngine {
    pub(super) fn replace_scoped_projection_internal(
        &self,
        request: &crate::StoreScopedProjectionReplaceRequest,
        media_blobs: Option<&[StoreSnapshotBlob]>,
        admission: &StoreTransactionAdmission,
    ) -> Result<crate::StoreScopedProjectionReplaceReport> {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        state.require_outside_turn_batch()?;
        admission.validate_inside_engine_fence(self.capacity, &self.admission_authority)?;
        if media_blobs.is_none() {
            engine::reject_visual_episode_in_plain_scoped_replace(request)?;
        }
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
        let scoped_addresses = transaction::scoped_projection_json_addresses_with_admission(
            &request.json_namespaces,
            &state.json,
            &request.scope,
            admission.operation_capacity(),
            |(namespace, key), value, usage| {
                let row = json_row(namespace, key, value);
                match usage {
                    transaction::ScopedRowUse::Inspect => {
                        memory.check_scratch(row.saturating_mul(4))
                    }
                    transaction::ScopedRowUse::Retain => memory.charge_scoped_row(row, value),
                }
            },
        )?;
        let mut deleted_event_ids = BTreeSet::new();
        for event in &state.events {
            if transaction::event_matches_scoped_projection(event, &request.scope) {
                memory.charge_scoped_row(event_row(event), event)?;
                if engine::event_is_replaced_by_scoped_projection(event, request) {
                    deleted_event_ids.insert(event.event_id.as_str());
                }
            }
        }
        crate::store_internal::platform::subject_authority::validate_scoped_replacement(
            admission,
            request,
            |namespace, key| {
                let value = state.json.get(&(namespace.into(), key.into()));
                if let Some(value) = value {
                    memory.charge_read(json_row(namespace, key, value))?;
                }
                Ok(value.cloned())
            },
        )?;
        let actual = transaction::scoped_projection_from_addresses(
            &request.scope,
            true,
            admission.operation_capacity(),
            &state.json,
            &state.events,
            scoped_addresses,
        )?;
        let source_closure = platform::scoped_projection_source::prepare(
            request,
            &actual,
            admission.operation_capacity(),
            |namespace, key| {
                let value = state.json.get(&(namespace.into(), key.into()));
                if let Some(value) = value {
                    memory.charge_read(json_row(namespace, key, value))?;
                }
                Ok(value.cloned())
            },
        )?;
        let mut deleted_json = BTreeSet::new();
        for doc in actual.json_docs {
            if !engine::json_document_is_preserved_by_scoped_projection(
                &doc.namespace,
                &doc.value,
                request,
            )? {
                deleted_json.insert((doc.namespace, doc.key));
            }
        }
        let (visual_plan, transcript_blob_plan, transcript_blobs_incoming) = match media_blobs {
            Some(blobs) => {
                let before_docs = deleted_json
                    .iter()
                    .filter_map(|(namespace, key)| {
                        state
                            .json
                            .get(&(namespace.clone(), key.clone()))
                            .map(|value| crate::StoreSnapshotJsonDoc {
                                namespace: namespace.clone(),
                                key: key.clone(),
                                value: value.clone(),
                            })
                    })
                    .collect::<Vec<_>>();
                let (transcript_blobs, visual_blobs): (Vec<_>, Vec<_>) = blobs
                    .iter()
                    .cloned()
                    .partition(|blob| {
                        blob.namespace
                            == crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE
                    });
                let tx_blob_plan =
                    crate::store_internal::unified_transcript::plan_scoped_transcript_blob_replace(
                        &before_docs,
                        &request.json_docs,
                        &transcript_blobs,
                    )?;
                let plan = engine::plan_scoped_visual_media_replace(
                    request,
                    &before_docs,
                    &visual_blobs,
                    admission.operation_capacity(),
                )?;
                let owners = engine::scoped_visual_media_owners(&request.scope, &before_docs)?;
                let old_blobs = owners
                    .keys()
                    .map(|key| {
                        let stored = state
                            .blobs
                            .get(&(perception::PERCEPTION_MEDIA_NAMESPACE.into(), key.clone()));
                        if let Some(blob) = stored {
                            memory.charge_read(blob_row(
                                perception::PERCEPTION_MEDIA_NAMESPACE,
                                key,
                                blob.capacity(),
                            ))?;
                        }
                        stored
                            .cloned()
                            .map(|value| StoreSnapshotBlob {
                                namespace: perception::PERCEPTION_MEDIA_NAMESPACE.into(),
                                key: key.clone(),
                                value,
                            })
                            .ok_or_else(|| {
                                Error::config(
                                    "store_scoped_visual_media",
                                    "old media owner has no blob",
                                )
                            })
                    })
                    .collect::<Result<Vec<_>>>()?;
                engine::validate_scoped_visual_media_blobs(
                    &owners,
                    &old_blobs,
                    admission.operation_capacity(),
                )?;
                for blob in &visual_blobs {
                    if state
                        .blobs
                        .contains_key(&(blob.namespace.clone(), blob.key.clone()))
                        && !plan.deleted_keys.contains(&blob.key)
                    {
                        return Err(Error::config(
                            "store_scoped_visual_media",
                            "new media key is owned outside the replaced projection",
                        ));
                    }
                }
                for blob in &transcript_blobs {
                    if state
                        .blobs
                        .contains_key(&(blob.namespace.clone(), blob.key.clone()))
                        && !tx_blob_plan.deleted_keys.contains(&blob.key)
                    {
                        return Err(Error::config(
                            "store_scoped_transcript_blob",
                            "new transcript blob key is owned outside the replaced projection",
                        ));
                    }
                }
                (Some(plan), Some(tx_blob_plan), transcript_blobs)
            }
            None => (None, None, Vec::new()),
        };
        let deleted_events = deleted_event_ids.len();
        let next_entries = state
            .json
            .len()
            .saturating_add(state.blobs.len())
            .saturating_sub(deleted_json.len())
            .saturating_add(request.json_docs.len())
            .saturating_add(source_closure.added_entries())
            .saturating_sub(
                visual_plan
                    .as_ref()
                    .map_or(0, |plan| plan.deleted_keys.len()),
            )
            .saturating_add(media_blobs.map_or(0, |blobs| blobs.len()));
        let next_events = state
            .events
            .len()
            .saturating_sub(deleted_events)
            .saturating_add(request.events.len())
            .saturating_add(source_closure.events.len());
        for doc in &request.json_docs {
            let address = (doc.namespace.clone(), doc.key.clone());
            if state.json.contains_key(&address) && !deleted_json.contains(&address) {
                return Err(Error::config(
                    "store_scoped_projection",
                    format!(
                        "replacement address {}/{} is owned by another projection scope",
                        doc.namespace, doc.key
                    ),
                ));
            }
        }
        if request
            .events
            .iter()
            .chain(&source_closure.events)
            .any(|event| {
                state.event_ids.contains(&event.event_id)
                    && !deleted_event_ids.contains(event.event_id.as_str())
            })
        {
            return Err(Error::config(
                "store_scoped_projection",
                "replacement would create a duplicate event id",
            ));
        }
        drop(deleted_event_ids);
        let count_whole_store = memory_usage::count_whole_store(admission.memory_sample);
        let retained_blob_bytes = if count_whole_store {
            let removed_bytes = visual_plan.as_ref().map_or(0, |plan| {
                plan.deleted_keys
                    .iter()
                    .filter_map(|key| {
                        state
                            .blobs
                            .get(&(perception::PERCEPTION_MEDIA_NAMESPACE.into(), key.clone()))
                    })
                    .map(Vec::len)
                    .sum()
            });
            state.ledger.blob_bytes.saturating_sub(removed_bytes)
        } else {
            0
        };
        validate_scoped_projection_post_image(
            admission,
            request,
            if count_whole_store {
                next_entries
            } else {
                request
                    .json_docs
                    .len()
                    .saturating_add(source_closure.documents.len())
                    .saturating_add(media_blobs.map_or(0, |b| b.len()))
            },
            [retained_blob_bytes],
            media_blobs
                .into_iter()
                .flatten()
                .map(|blob| blob.value.len()),
            if count_whole_store {
                next_events
            } else {
                request
                    .events
                    .len()
                    .saturating_add(source_closure.events.len())
            },
        )?;
        memory.charge_index_splits(
            &state,
            request
                .json_docs
                .len()
                .saturating_add(source_closure.documents.len()),
            media_blobs.map_or(0, |blobs| blobs.len()),
            request
                .events
                .len()
                .saturating_add(source_closure.events.len()),
        )?;
        memory.reserve_events(&mut state, next_events)?;
        if let Some(plan) = &visual_plan {
            for key in &plan.deleted_keys {
                state.delete_blob_record(&(
                    perception::PERCEPTION_MEDIA_NAMESPACE.into(),
                    key.clone(),
                ));
            }
            if let Some(tx_plan) = &transcript_blob_plan {
                for key in &tx_plan.deleted_keys {
                    state.delete_blob_record(&(
                        crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE.into(),
                        key.clone(),
                    ));
                }
            }
            for blob in media_blobs.into_iter().flatten() {
                state.put_blob_record(
                    (blob.namespace.clone(), blob.key.clone()),
                    blob.value.clone(),
                );
            }
            let _ = transcript_blobs_incoming;
        }
        for address in &deleted_json {
            state.delete_json(address);
        }
        let InMemoryStoreEngineState {
            events,
            event_ids,
            ledger,
            ..
        } = &mut *state;
        events.retain(|event| {
            if engine::event_is_replaced_by_scoped_projection(event, request) {
                ledger.rows = ledger.rows.saturating_sub(event_row(event));
                event_ids.remove(&event.event_id);
                return false;
            }
            true
        });
        for doc in request.json_docs.iter().chain(&source_closure.documents) {
            state.put_json((doc.namespace.clone(), doc.key.clone()), doc.value.clone());
        }
        for event in request.events.iter().cloned().chain(source_closure.events) {
            state.push_event(event);
        }
        memory.finish(&mut state);
        Ok(crate::StoreScopedProjectionReplaceReport {
            admission_report_id: admission.report_id().to_string(),
            deleted_json: deleted_json.len(),
            inserted_json: request.json_docs.len(),
            deleted_events,
            inserted_events: request.events.len(),
        })
    }
}
