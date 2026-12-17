//! Governed scoped archives use the same protected owners and replacement fence on every host.
use super::*;

impl StorePlatform {
    #[cfg(feature = "sqlite-store")]
    pub(crate) fn scoped_archive_manifest(
        &self,
        scope: &StoreScopedProjectionScope,
        includes_private: bool,
    ) -> StoreSchemaManifest {
        let mut manifest = self.schema_manifest.clone();
        manifest.projection_scope = crate::store_internal::StoreProjectionScope::MemorySpace {
            memory_space_id: scope.memory_space_id.clone(),
            physical_owning_scope: scope.physical_owning_scope.clone(),
            includes_private,
        };
        manifest
    }

    pub(crate) fn export_memory_space_projection_impl(
        &self,
        scope: &StoreScopedProjectionScope,
        pinned_runtime_budget: Option<&RuntimeBudgetReport>,
        include_visual_media: bool,
        include_transcript_blobs: bool,
    ) -> Result<(StoreSnapshot, StoreMemorySpaceProjectionReport)> {
        let owned_runtime_budget;
        let runtime_budget = if let Some(runtime_budget) = pinned_runtime_budget {
            runtime_budget
        } else {
            owned_runtime_budget = self.current_runtime_budget(current_unix_secs());
            &owned_runtime_budget
        };
        let operation_capacity =
            StoreCapacityBudget::from_runtime_budget(runtime_budget.store_budget);
        let request = StoreScopedProjectionRequest {
            scope: scope.clone(),
            json_namespaces: store_memory_space_archive_json_namespaces()
                .map(str::to_string)
                .collect(),
            include_events: true,
        };
        let selected = if include_transcript_blobs {
            self.engine.read_scoped_projection_with_transcript_blobs(
                &request,
                operation_capacity,
                include_visual_media,
            )?
        } else if include_visual_media {
            self.engine
                .read_scoped_projection_with_visual_media(&request, operation_capacity)?
        } else {
            let projection = self
                .engine
                .read_scoped_projection(&request, operation_capacity)?;
            crate::store_internal::engine::StoreScopedVisualMediaProjection {
                projection,
                blobs: Vec::new(),
            }
        };
        let (projection, media_blobs) = (selected.projection, selected.blobs);
        let mut omitted_private_entries = 0usize;
        let mut json_docs = Vec::with_capacity(projection.json_docs.len());
        for mut document in projection.json_docs {
            if document.namespace == TRANSCRIPT_QUERY_KEYRING_NAMESPACE
                || crate::store_internal::engine::json_document_is_protected_owner(
                    &document.namespace,
                    &document.value,
                )?
            {
                omitted_private_entries = omitted_private_entries.saturating_add(1);
                continue;
            }
            if !include_visual_media {
                if let Some(semantic) =
                    crate::store_internal::perception::project_perception_semantic_archive_doc(
                        &document.namespace,
                        &document.key,
                        &document.value,
                    )?
                {
                    document.value = semantic;
                }
            }
            json_docs.push(document);
        }
        let events = projection
            .events
            .into_iter()
            .filter(|event| !crate::store_internal::engine::event_is_protected_owner(event))
            .collect();
        let snapshot =
            StoreSnapshot::new(self.schema_manifest.clone(), json_docs, media_blobs, events);
        crate::store_internal::perception::validate_perception_store_image(
            &BackendTransactionState {
                json: snapshot
                    .json_docs
                    .iter()
                    .map(|doc| ((doc.namespace.clone(), doc.key.clone()), doc.value.clone()))
                    .collect(),
                blobs: snapshot
                    .blobs
                    .iter()
                    .map(|blob| {
                        (
                            (blob.namespace.clone(), blob.key.clone()),
                            blob.value.clone(),
                        )
                    })
                    .collect(),
                events: Vec::new(),
            },
        )?;
        self.enforce_snapshot_budget(
            &snapshot,
            self.capacity.snapshot_max_bytes,
            "memory_space_export",
        )?;
        Ok((
            snapshot,
            StoreMemorySpaceProjectionReport {
                omitted_private_entries,
                operation_capacity,
                max_retained_long_term_revisions_per_owner: runtime_budget
                    .governed_state_budget
                    .max_retained_long_term_revisions_per_owner,
            },
        ))
    }

    pub(crate) fn replace_memory_space_projection_with_report(
        &self,
        scope: &StoreScopedProjectionScope,
        snapshot: &StoreSnapshot,
        pinned_runtime_budget: Option<&RuntimeBudgetReport>,
    ) -> Result<StoreScopedProjectionReplaceReport> {
        let owned_runtime_budget;
        let runtime_budget = if let Some(runtime_budget) = pinned_runtime_budget {
            runtime_budget
        } else {
            owned_runtime_budget = self.current_runtime_budget(current_unix_secs());
            &owned_runtime_budget
        };
        let operation_capacity =
            StoreCapacityBudget::from_runtime_budget(runtime_budget.store_budget);
        if snapshot
            .json_docs
            .iter()
            .any(|document| document.namespace == TRANSCRIPT_QUERY_KEYRING_NAMESPACE)
        {
            return Err(Error::config(
                "memory_space_import",
                "typed memory-space archive must not carry transcript cursor authority",
            ));
        }
        for document in &snapshot.json_docs {
            if crate::store_internal::engine::json_document_is_protected_owner(
                &document.namespace,
                &document.value,
            )? {
                return Err(Error::config(
                    "memory_space_import",
                    "typed memory-space archive must not contain protected authoritative owner state",
                ));
            }
        }
        if snapshot
            .events
            .iter()
            .any(crate::store_internal::engine::event_is_protected_owner)
        {
            return Err(Error::config(
                "memory_space_import",
                "typed memory-space archive must not contain protected authoritative owner events",
            ));
        }
        let mut admitted_snapshot = snapshot.clone();
        if admitted_snapshot.json_docs.iter().any(|document| {
            document.namespace == CONVERSATION_RECALL_MANIFEST_NAMESPACE
                || transcript_query_namespace_is_derived(&document.namespace)
        }) {
            let keyring = Self::fresh_query_keyring(&scope.memory_space_id, current_unix_secs())?;
            admitted_snapshot.json_docs.push(StoreSnapshotJsonDoc {
                namespace: TRANSCRIPT_QUERY_KEYRING_NAMESPACE.to_string(),
                key: keyring_key(&scope.memory_space_id),
                value: bm_core::compact_runtime::json::to_value(keyring)
                    .map_err(|error| Error::config("memory_space_import", error.to_string()))?,
            });
        }
        snapshot_and_index_ops::validate_snapshot(
            &admitted_snapshot,
            &runtime_budget.governed_state_budget,
            operation_capacity,
            snapshot_and_index_ops::SnapshotAuthority::ScopedArchive,
        )?;
        validate_scoped_projection_governed_closure(&admitted_snapshot, scope)?;
        if admitted_snapshot.json_docs.iter().any(|document| {
            document.namespace
                == crate::store_internal::perception::PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE
        }) {
            return Err(Error::config(
                "memory_space_import",
                "a memory archive cannot install a live visual source authorization",
            ));
        }
        let admission = self.store_transaction_admission_for_report(runtime_budget)?;
        let mut request = StoreScopedProjectionReplaceRequest {
            scope: scope.clone(),
            json_namespaces: store_memory_space_archive_json_namespaces()
                .filter(|namespace| {
                    *namespace
                        != crate::store_internal::perception::PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE
                        && (scope.mounted_subject_id().is_some()
                            || !matches!(
                                *namespace,
                                crate::store_internal::perception::PERCEPTION_EPISODE_NAMESPACE
                                    | crate::store_internal::perception::PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE
                            ))
                })
                .map(str::to_string)
                .collect(),
            json_docs: admitted_snapshot.json_docs,
            events: admitted_snapshot.events,
            preserve_protected_owner_state: true,
            source_closure: None,
        };
        self.bind_scoped_source_closure(&mut request, operation_capacity, current_unix_secs())?;
        let media = scope
            .mounted_subject_id()
            .map(|_| snapshot.blobs.as_slice());
        match media {
            Some(blobs) => self
                .engine
                .replace_scoped_projection_with_visual_media(&request, blobs, &admission),
            None => self.engine.replace_scoped_projection(&request, &admission),
        }
    }
}
