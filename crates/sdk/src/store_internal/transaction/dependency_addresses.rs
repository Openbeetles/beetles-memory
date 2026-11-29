#![allow(unused_imports)]
use super::*;

#[cfg(feature = "nonproduction-replay-harness")]
pub(crate) fn validate_restore_post_image_blob_bytes(
    capacity: StoreCapacityBudget,
    retained_blob_lengths: impl IntoIterator<Item = usize>,
    replacement_blob_lengths: impl IntoIterator<Item = usize>,
) -> Result<usize> {
    let final_blob_bytes = retained_blob_lengths
        .into_iter()
        .chain(replacement_blob_lengths)
        .try_fold(0_usize, |total, len| {
            total
                .checked_add(len)
                .ok_or_else(|| store_budget_error("restore post-image blob byte count overflow"))
        })?;
    if final_blob_bytes > capacity.blob_max_bytes {
        return Err(store_budget_error(format!(
            "restore post-image blob bytes {} exceed {}",
            final_blob_bytes, capacity.blob_max_bytes
        )));
    }
    Ok(final_blob_bytes)
}

pub(super) fn materialize_conditional_mutations(
    request: &StoreTransactionRequest,
    current: &BackendTransactionState,
) -> Result<StoreTransactionRequest> {
    let mut effective = request.clone();
    effective.mutations.clear();
    for mutation in &request.mutations {
        match mutation {
            StoreEngineMutation::DeleteJsonIfPresent {
                namespace,
                key,
                event_template,
            } => {
                let Some(before_image) = current.json.get(&(namespace.clone(), key.clone())) else {
                    continue;
                };
                effective.mutations.push(StoreEngineMutation::DeleteJson {
                    namespace: namespace.clone(),
                    key: key.clone(),
                });
                effective.mutations.push(StoreEngineMutation::AppendEvent {
                    event: Box::new(event_template.materialize_json(before_image)?),
                });
            }
            StoreEngineMutation::DeleteBlobIfPresent {
                namespace,
                key,
                event_template,
            } => {
                let Some(before_image) = current.blobs.get(&(namespace.clone(), key.clone()))
                else {
                    continue;
                };
                effective.mutations.push(StoreEngineMutation::DeleteBlob {
                    namespace: namespace.clone(),
                    key: key.clone(),
                });
                effective.mutations.push(StoreEngineMutation::AppendEvent {
                    event: Box::new(event_template.materialize_blob(before_image)),
                });
            }
            _ => effective.mutations.push(mutation.clone()),
        }
    }
    Ok(effective)
}

pub(crate) fn mutation_event_id(mutation: &StoreEngineMutation) -> Option<&str> {
    match mutation {
        StoreEngineMutation::AppendEvent { event } => Some(event.event_id.as_str()),
        StoreEngineMutation::DeleteJsonIfPresent { event_template, .. }
        | StoreEngineMutation::DeleteBlobIfPresent { event_template, .. } => {
            Some(event_template.event_id())
        }
        _ => None,
    }
}

pub(super) fn content_hash_from_bytes(bytes: &[u8]) -> String {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

pub(super) fn backend_budget_report(
    admission: &StoreTransactionAdmission,
    current: StoreBackendUsage,
    next_kv_entries: usize,
    next_blob_bytes: usize,
    next_event_count: usize,
) -> StoreMutationBudgetReport {
    let capacity = admission.operation_capacity();
    StoreMutationBudgetReport {
        admission_report_id: admission.report_id().to_string(),
        required_events: next_event_count.saturating_sub(current.event_count),
        remaining_events: capacity
            .event_log_max_items
            .saturating_sub(next_event_count),
        required_kv_entries: next_kv_entries.saturating_sub(current.kv_entries),
        remaining_kv_entries: capacity.kv_max_entries.saturating_sub(next_kv_entries),
        required_blob_bytes: next_blob_bytes.saturating_sub(current.blob_bytes),
        remaining_blob_bytes: capacity.blob_max_bytes.saturating_sub(next_blob_bytes),
    }
}

#[cfg(feature = "nonproduction-replay-harness")]
pub(crate) fn read_consistent_from_state(
    request: &StoreConsistentReadRequest,
    state: &BackendTransactionState,
) -> StoreConsistentReadResult {
    StoreConsistentReadResult {
        json: request
            .json
            .iter()
            .map(|address| StoreConsistentJsonRead {
                address: address.clone(),
                value: state
                    .json
                    .get(&(address.namespace.clone(), address.key.clone()))
                    .cloned(),
            })
            .collect(),
        blobs: request
            .blobs
            .iter()
            .map(|address| StoreConsistentBlobRead {
                address: address.clone(),
                value: state
                    .blobs
                    .get(&(address.namespace.clone(), address.key.clone()))
                    .cloned(),
            })
            .collect(),
        events: if request.include_events {
            state.events.clone()
        } else {
            Vec::new()
        },
    }
}

pub(super) fn scoped_projection_receipt(
    json_docs: &[StoreSnapshotJsonDoc],
    events: &[MemoryStoreEvent],
) -> Result<StoreReadReceipt> {
    let mut hasher = Sha256::new();
    hasher.update(b"beetle_memory_scoped_projection_read_v1");
    for doc in json_docs {
        update_read_digest(&mut hasher, doc.namespace.as_bytes());
        update_read_digest(&mut hasher, doc.key.as_bytes());
        let value = bm_core::compact_runtime::json::to_vec(&doc.value)
            .map_err(|error| Error::config("store_consistent_read", error.to_string()))?;
        update_read_digest(&mut hasher, &value);
    }
    for event in events {
        let value = bm_core::compact_runtime::json::to_vec(event)
            .map_err(|error| Error::config("store_consistent_read", error.to_string()))?;
        update_read_digest(&mut hasher, &value);
    }
    Ok(StoreReadReceipt {
        state_digest: format!("{:x}", hasher.finalize()),
        json_doc_count: json_docs.len(),
        blob_count: 0,
        event_count: events.len(),
        entry_count: json_docs.len(),
        json_bytes: json_docs
            .iter()
            .map(|doc| serialized_json_len(&doc.value))
            .collect::<Result<Vec<_>>>()?
            .into_iter()
            .sum(),
        blob_bytes: 0,
    })
}

pub(crate) fn read_bounded_known_keys_from_parts(
    json_keys: &[(String, String)],
    blob_keys: &[(String, String)],
    include_events: bool,
    capacity: StoreCapacityBudget,
    json: &BTreeMap<(String, String), Value>,
    blobs: &BTreeMap<(String, String), Vec<u8>>,
    all_events: &[MemoryStoreEvent],
) -> Result<StoreBoundedKnownKeyReadResult> {
    let requested_entries = json_keys.len().saturating_add(blob_keys.len());
    if requested_entries > capacity.kv_max_entries {
        return Err(Error::config(
            "store_consistent_read_budget_exceeded",
            format!(
                "requested entries {requested_entries} exceed {}",
                capacity.kv_max_entries
            ),
        ));
    }
    reject_duplicate_known_keys(json_keys, "json")?;
    reject_duplicate_known_keys(blob_keys, "blob")?;

    let mut json_bytes = 0usize;
    let mut json_reads = Vec::with_capacity(json_keys.len());
    for (namespace, key) in json_keys {
        enforce_logical_key_budget(capacity, namespace, key, "store_consistent_read")?;
        let value = json.get(&(namespace.clone(), key.clone()));
        if let Some(value) = value {
            json_bytes = json_bytes.saturating_add(serialized_json_len(value)?);
            if json_bytes > capacity.snapshot_max_bytes {
                return Err(Error::config(
                    "store_consistent_read_budget_exceeded",
                    format!(
                        "json bytes {json_bytes} exceed {}",
                        capacity.snapshot_max_bytes
                    ),
                ));
            }
        }
        json_reads.push(StoreBoundedKnownJsonRead {
            namespace: namespace.clone(),
            key: key.clone(),
            value: value.cloned(),
        });
    }

    let mut blob_bytes = 0usize;
    let mut blob_reads = Vec::with_capacity(blob_keys.len());
    for (namespace, key) in blob_keys {
        enforce_logical_key_budget(capacity, namespace, key, "store_consistent_read")?;
        let value = blobs.get(&(namespace.clone(), key.clone()));
        if let Some(value) = value {
            blob_bytes = blob_bytes.saturating_add(value.len());
            if blob_bytes > capacity.blob_max_bytes {
                return Err(Error::config(
                    "store_consistent_read_budget_exceeded",
                    format!("blob bytes {blob_bytes} exceed {}", capacity.blob_max_bytes),
                ));
            }
        }
        blob_reads.push(StoreBoundedKnownBlobRead {
            namespace: namespace.clone(),
            key: key.clone(),
            value: value.cloned(),
        });
    }

    let events = if include_events {
        if all_events.len() > capacity.event_log_max_items {
            return Err(Error::config(
                "store_consistent_read_budget_exceeded",
                format!(
                    "event items {} exceed {}",
                    all_events.len(),
                    capacity.event_log_max_items
                ),
            ));
        }
        let mut total_json_bytes = json_bytes;
        for event in all_events {
            total_json_bytes = total_json_bytes.saturating_add(serialized_len(event)?);
            if total_json_bytes > capacity.snapshot_max_bytes {
                return Err(Error::config(
                    "store_consistent_read_budget_exceeded",
                    format!(
                        "json and event bytes {total_json_bytes} exceed {}",
                        capacity.snapshot_max_bytes
                    ),
                ));
            }
        }
        all_events.to_vec()
    } else {
        Vec::new()
    };
    let receipt = known_key_read_receipt(&json_reads, &blob_reads, &events)?;
    Ok(StoreBoundedKnownKeyReadResult {
        json: json_reads,
        blobs: blob_reads,
        events,
        receipt,
    })
}

#[cfg_attr(feature = "target-esp", allow(dead_code))]
pub(super) fn read_json_known_keys_exact(
    session: &mut dyn StoreImmutableReadSession,
    addresses: &[(String, String)],
    stage: &'static str,
) -> Result<Vec<StoreBoundedKnownJsonRead>> {
    let reads = session.read_json_known_keys(addresses)?;
    if reads.len() != addresses.len()
        || reads
            .iter()
            .zip(addresses)
            .any(|(read, (namespace, key))| &read.namespace != namespace || &read.key != key)
    {
        return Err(Error::config(
            stage,
            "immutable read session returned an extra, missing, or wrong JSON address",
        ));
    }
    Ok(reads)
}

pub(crate) fn json_document_matches_scoped_projection(
    namespace: &str,
    key: &str,
    value: &Value,
    scope: &crate::StoreScopedProjectionScope,
) -> bool {
    if namespace == RUNTIME_SKILL_RECORD_NAMESPACE {
        return bm_core::compact_runtime::json::from_value::<RuntimeSkillOwnerRecord>(
            value.clone(),
        )
        .is_ok_and(|record| {
            record.memory_space_id == scope.memory_space_id
                && record.owning_scope == scope.runtime_skill_owning_scope()
                && record.physical_key == key
                && canonical_runtime_skill_owner_key(
                    &record.memory_space_id,
                    &record.owning_scope,
                    &record.owner_ref.owner_id,
                )
                .is_ok_and(|expected| expected == key)
        });
    }
    if namespace == RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE {
        return bm_core::compact_runtime::json::from_value::<RuntimeSkillScopeManifest>(
            value.clone(),
        )
        .is_ok_and(|manifest| {
            manifest.memory_space_id == scope.memory_space_id
                && manifest.owning_scope == scope.runtime_skill_owning_scope()
                && manifest.physical_key == key
                && runtime_skill_scope_manifest_key(
                    &manifest.memory_space_id,
                    &manifest.owning_scope,
                )
                .is_ok_and(|expected| expected == key)
        });
    }
    let Some(mounted_subject_id) = scope.mounted_subject_id() else {
        return false;
    };
    let long_term_owner_id = scope.memory_space_id.as_str();
    match namespace {
        LONG_TERM_VERSION_MATERIAL_NAMESPACE => bm_core::compact_runtime::json::from_value::<
            LongTermMemoryVersionMaterial,
        >(value.clone())
        .is_ok_and(|material| {
            material.memory_space_id == scope.memory_space_id
                && material.factual_owner_id == long_term_owner_id
                && long_term_version_material_key(
                    &material.memory_space_id,
                    &material.factual_owner_id,
                    &material.owner_ref,
                    material.owner_revision,
                )
                .is_ok_and(|expected| expected == key)
        }),
        LONG_TERM_HEAD_MANIFEST_NAMESPACE => {
            bm_core::compact_runtime::json::from_value::<LongTermMemoryHeadManifest>(value.clone())
                .is_ok_and(|head| {
                    head.memory_space_id == scope.memory_space_id
                        && head.factual_owner_id == long_term_owner_id
                        && long_term_version_head_key(
                            &head.memory_space_id,
                            &head.factual_owner_id,
                            &head.owner_ref,
                        )
                        .is_ok_and(|expected| expected == key)
                })
        }
        LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE => bm_core::compact_runtime::json::from_value::<
            LongTermMemoryVersionScopeManifest,
        >(value.clone())
        .is_ok_and(|manifest| {
            manifest.memory_space_id == scope.memory_space_id
                && manifest.factual_owner_id == long_term_owner_id
                && manifest.physical_key == key
                && long_term_version_scope_manifest_key(
                    &manifest.memory_space_id,
                    &manifest.factual_owner_id,
                )
                .is_ok_and(|expected| expected == key)
        }),
        "long_term" => false,
        namespace
            if crate::store_internal::schema::is_subject_global_soul_json_namespace(namespace) =>
        {
            false
        }
        "conversation_transcript" => {
            value
                .get("key")
                .and_then(|key| key.get("memory_space_id"))
                .and_then(Value::as_str)
                == Some(scope.memory_space_id.as_str())
                && value.get("subject").and_then(Value::as_str) == Some(mounted_subject_id)
        }
        bm_core::memory::SUBJECT_WORKING_CONTINUITY_NAMESPACE => {
            bm_core::compact_runtime::json::from_value::<
                bm_core::memory::SubjectWorkingContinuityV1,
            >(value.clone())
            .is_ok_and(|doc| {
                doc.validate_contract().is_ok()
                    && doc.memory_space_id == scope.memory_space_id
                    && doc.mounted_subject_id == mounted_subject_id
                    && bm_core::memory::subject_working_continuity_key(
                        &doc.memory_space_id,
                        &doc.mounted_subject_id,
                    ) == key
            })
        }
        TRANSCRIPT_CATALOG_PAGE_NAMESPACE => {
            bm_core::compact_runtime::json::from_value::<TranscriptCatalogPageV1>(value.clone())
                .is_ok_and(|page| {
                    page.validate().is_ok()
                        && page.memory_space_id == scope.memory_space_id
                        && page.mounted_subject_id == mounted_subject_id
                        && catalog_page_key(
                            &page.memory_space_id,
                            &page.mounted_subject_id,
                            page.channel_id.as_deref(),
                            page.page_id,
                        ) == key
                })
        }
        TRANSCRIPT_CATALOG_ROOT_NAMESPACE => {
            bm_core::compact_runtime::json::from_value::<TranscriptCatalogRootV1>(value.clone())
                .is_ok_and(|root| {
                    root.memory_space_id == scope.memory_space_id
                        && root.mounted_subject_id == mounted_subject_id
                        && catalog_root_key(
                            &root.memory_space_id,
                            &root.mounted_subject_id,
                            root.channel_id.as_deref(),
                        ) == key
                })
        }
        TRANSCRIPT_TIME_POSTING_NAMESPACE => {
            bm_core::compact_runtime::json::from_value::<TranscriptTimePostingPageV1>(value.clone())
                .is_ok_and(|page| {
                    page.key.memory_space_id == scope.memory_space_id
                        && page.mounted_subject_id == mounted_subject_id
                        && time_posting_key(
                            &page.key,
                            &page.mounted_subject_id,
                            page.utc_day,
                            page.page_id,
                        ) == key
                })
        }
        TRANSCRIPT_TIME_ROOT_NAMESPACE => {
            bm_core::compact_runtime::json::from_value::<TranscriptTimePostingRootV1>(value.clone())
                .is_ok_and(|root| {
                    root.validate().is_ok()
                        && root.key.memory_space_id == scope.memory_space_id
                        && root.mounted_subject_id == mounted_subject_id
                        && time_root_key(&root.key, &root.mounted_subject_id, root.utc_day) == key
                })
        }
        TRANSCRIPT_QUERY_KEYRING_NAMESPACE => {
            bm_core::compact_runtime::json::from_value::<TranscriptQueryKeyringV1>(value.clone())
                .is_ok_and(|keyring| {
                    keyring
                        .validate_for_memory_space(&scope.memory_space_id)
                        .is_ok()
                        && keyring_key(&keyring.memory_space_id) == key
                })
        }
        ARCHIVE_RECALL_MANIFEST_NAMESPACE
        | CONVERSATION_RECALL_MANIFEST_NAMESPACE
        | CONVERSATION_TRANSCRIPT_PAGE_NAMESPACE
        | CONVERSATION_TRANSCRIPT_AUX_MANIFEST_NAMESPACE => {
            value.get("memory_space_id").and_then(Value::as_str)
                == Some(scope.memory_space_id.as_str())
                && value.get("mounted_subject_id").and_then(Value::as_str)
                    == Some(mounted_subject_id)
        }
        CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE => {
            value.get("memory_space_id").and_then(Value::as_str)
                == Some(scope.memory_space_id.as_str())
                && value.get("mounted_subject_id").and_then(Value::as_str)
                    == Some(long_term_owner_id)
                && control_plane_scope_manifest_key(&scope.memory_space_id, long_term_owner_id)
                    .is_ok_and(|expected| expected == key)
        }
        "memory_graph_nodes"
        | "memory_graph_edges"
        | "memory_graph_backlinks"
        | "memory_graph_indexes"
        | "memory_graph_revisions"
        | "memory_graph_manifests"
        | "memory_graph_node_memberships"
        | "memory_graph_edge_memberships"
        | "memory_graph_backlink_memberships"
        | "governed_evidence_documents"
        | "governed_evidence_source_refs"
        | "governed_evidence_source_claim_manifests" => {
            value.get("memory_space_id").and_then(Value::as_str)
                == Some(scope.memory_space_id.as_str())
                && value.get("mounted_subject_id").and_then(Value::as_str)
                    == Some(mounted_subject_id)
        }
        "conversation_transcript_alias"
        | "conversation_transcript_attr"
        | "conversation_transcript_derived_ref"
        | "turn_ledger"
        | "continuity_capsule"
        | "turn_continuity_evidence" => {
            value.get("memory_space_id").and_then(Value::as_str)
                == Some(scope.memory_space_id.as_str())
                && (value.get("mounted_subject_id").and_then(Value::as_str)
                    == Some(mounted_subject_id)
                    || value.get("subject_id").and_then(Value::as_str) == Some(mounted_subject_id))
        }
        _ => thick_plane_scope::thick_plane_json_belongs_to_scope(
            namespace,
            key,
            value,
            scope,
            mounted_subject_id,
            long_term_owner_id,
        )
        .unwrap_or(false),
    }
}

/// A scoped archive may restore historical evidence, never overwrite a local
/// deletion, source ban, or stricter current authorization. Backends call this
/// under their own replace fence immediately before constructing the post-image.
pub(crate) fn event_matches_scoped_projection(
    event: &MemoryStoreEvent,
    scope: &crate::StoreScopedProjectionScope,
) -> bool {
    event.scope.memory_space_id == scope.memory_space_id
        && event.scope.physical_owning_scope == scope.physical_owning_scope
        && scope
            .mounted_subject_id()
            .is_none_or(|subject_id| event.scope.subject_id == subject_id)
}

/// Masked/deleted transcript postings remain durable but are no longer discoverable
/// from the current text. A replacement may claim such an already-known address
/// only through its canonical search owner and exact same-scope root.
#[cfg_attr(feature = "target-esp", allow(dead_code))]
pub(crate) fn existing_scoped_search_owner_is_replaceable(
    namespace: &str,
    key: &str,
    value: &Value,
    scope: &crate::StoreScopedProjectionScope,
    mut read_json: impl FnMut(&str, &str) -> Result<Option<Value>>,
) -> Result<bool> {
    if !matches!(
        namespace,
        TRANSCRIPT_SEARCH_ROOT_NAMESPACE | TRANSCRIPT_SEARCH_POSTING_NAMESPACE
    ) || !json_document_matches_scoped_projection(namespace, key, value, scope)
    {
        return Ok(false);
    }
    if namespace == TRANSCRIPT_SEARCH_ROOT_NAMESPACE {
        let root: TranscriptSearchPostingRootV1 =
            bm_core::compact_runtime::json::from_value(value.clone()).map_err(|_| {
                Error::config("store_scoped_projection", "invalid existing search root")
            })?;
        root.validate()?;
        return Ok(true);
    }
    let page: TranscriptSearchPostingPageV1 =
        bm_core::compact_runtime::json::from_value(value.clone()).map_err(|_| {
            Error::config("store_scoped_projection", "invalid existing search posting")
        })?;
    let root_key = search_root_key(
        &page.memory_space_id,
        &page.mounted_subject_id,
        &page.term_digest,
    );
    let root_value = read_json(TRANSCRIPT_SEARCH_ROOT_NAMESPACE, &root_key)?.ok_or_else(|| {
        Error::config(
            "store_scoped_projection",
            "existing search posting has no exact root",
        )
    })?;
    if !json_document_matches_scoped_projection(
        TRANSCRIPT_SEARCH_ROOT_NAMESPACE,
        &root_key,
        &root_value,
        scope,
    ) {
        return Ok(false);
    }
    let root: TranscriptSearchPostingRootV1 =
        bm_core::compact_runtime::json::from_value(root_value).map_err(|_| {
            Error::config("store_scoped_projection", "invalid existing search root")
        })?;
    root.validate()?;
    page.validate_for_root(&root)?;
    for entry in &page.locators {
        entry.locator.validate()?;
    }
    Ok(true)
}

pub(crate) fn read_scoped_projection_from_parts(
    request: &crate::StoreScopedProjectionRequest,
    capacity: StoreCapacityBudget,
    json: &BTreeMap<(String, String), Value>,
    events: &[MemoryStoreEvent],
) -> Result<crate::StoreScopedProjection> {
    let scoped_addresses =
        scoped_projection_json_addresses(&request.json_namespaces, json, &request.scope, capacity)?;
    let scoped_json = scoped_addresses
        .into_iter()
        .filter_map(|address| json.get(&address).cloned().map(|value| (address, value)))
        .collect_btree_map();
    validate_scoped_recall_manifest_documents(&scoped_json, &BTreeMap::new(), &request.scope)?;
    validate_scoped_control_plane_documents(&scoped_json, &request.scope, capacity.kv_max_entries)?;
    let mut scoped_events = Vec::new();
    if request.include_events {
        for event in events
            .iter()
            .filter(|event| event_matches_scoped_projection(event, &request.scope))
        {
            if scoped_events.len() == capacity.event_log_max_items {
                return Err(Error::config(
                    "store_scoped_projection_budget_exceeded",
                    "scoped projection exceeds the pinned event budget",
                ));
            }
            scoped_events.push(event.clone());
        }
    }
    let json_docs = scoped_json
        .into_iter()
        .map(|((namespace, key), value)| StoreSnapshotJsonDoc {
            namespace,
            key,
            value,
        })
        .collect::<Vec<_>>();
    let json_bytes = json_docs.iter().try_fold(0_usize, |total, doc| {
        let bytes = serialized_json_len(&doc.value)?;
        total
            .checked_add(bytes)
            .ok_or_else(|| store_budget_error("scoped projection JSON byte count overflow"))
    })?;
    if json_docs.len() > capacity.kv_max_entries
        || scoped_events.len() > capacity.event_log_max_items
        || json_bytes > capacity.snapshot_max_bytes
    {
        return Err(Error::config(
            "store_scoped_projection_budget_exceeded",
            "scoped projection exceeds the pinned operation budget",
        ));
    }
    Ok(crate::StoreScopedProjection {
        scope: request.scope.clone(),
        receipt: scoped_projection_receipt(&json_docs, &scoped_events)?,
        json_docs,
        events: scoped_events,
    })
}

#[inline(never)]
pub(crate) fn scoped_projection_json_addresses(
    json_namespaces: &[String],
    json: &BTreeMap<(String, String), Value>,
    scope: &crate::StoreScopedProjectionScope,
    capacity: StoreCapacityBudget,
) -> Result<BTreeSet<(String, String)>> {
    scoped_projection_root_addresses(json_namespaces, scope)?;
    let namespaces = json_namespaces
        .iter()
        .map(String::as_str)
        .collect_btree_set();
    let mut scoped = BTreeMap::new();
    let mut scoped_bytes = 0_usize;
    for (address, value) in json.iter().filter(|((namespace, key), value)| {
        namespaces.contains(namespace.as_str())
            && json_document_matches_scoped_projection(namespace, key, value, scope)
    }) {
        admit_scoped_projection_value(&mut scoped_bytes, scoped.len(), value, capacity)?;
        scoped.insert(address.clone(), value.clone());
    }
    loop {
        let dependencies = scoped_projection_dependency_addresses(&scoped, json_namespaces, scope)?;
        let mut changed = false;
        for address in dependencies {
            if scoped.contains_key(&address) {
                continue;
            }
            if let Some(value) = json.get(&address) {
                admit_scoped_projection_value(&mut scoped_bytes, scoped.len(), value, capacity)?;
                scoped.insert(address, value.clone());
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    Ok(scoped.into_keys().collect())
}

pub(super) fn admit_scoped_projection_value(
    scoped_bytes: &mut usize,
    scoped_len: usize,
    value: &Value,
    capacity: StoreCapacityBudget,
) -> Result<()> {
    if scoped_len == capacity.kv_max_entries {
        return Err(Error::config(
            "store_scoped_projection_budget_exceeded",
            "scoped projection exceeds the pinned entry budget",
        ));
    }
    *scoped_bytes = (*scoped_bytes)
        .checked_add(serialized_json_len(value)?)
        .ok_or_else(|| store_budget_error("scoped projection JSON byte count overflow"))?;
    if *scoped_bytes > capacity.snapshot_max_bytes {
        return Err(Error::config(
            "store_scoped_projection_budget_exceeded",
            "scoped projection exceeds the pinned byte budget",
        ));
    }
    Ok(())
}

pub(crate) fn scoped_projection_dependency_addresses(
    scoped_json: &BTreeMap<(String, String), Value>,
    json_namespaces: &[String],
    scope: &crate::StoreScopedProjectionScope,
) -> Result<Vec<(String, String)>> {
    let namespaces = json_namespaces
        .iter()
        .map(String::as_str)
        .collect_btree_set();
    let mut addresses = BTreeSet::new();
    addresses.extend(scoped_manifest_dependency_addresses(
        scoped_json,
        &namespaces,
        scope,
    )?);
    addresses.extend(scoped_relationship_dependency_addresses(
        scoped_json,
        &namespaces,
    )?);
    if namespaces.contains("long_term") {
        addresses.extend(scoped_long_term_addresses_from_facet_docs(
            scoped_json,
            scope,
        )?);
    }
    addresses.extend(scoped_typed_recall_index_addresses(
        scoped_json,
        &namespaces,
        scope,
    )?);
    addresses.extend(scoped_graph_dependency_addresses(scoped_json, &namespaces)?);
    addresses.extend(scoped_transcript_query_dependency_addresses(
        scoped_json,
        &namespaces,
        scope,
    )?);
    addresses.extend(procedural_tx_gate::scoped_procedural_dependency_addresses(
        scoped_json,
        &namespaces,
        scope,
    )?);
    Ok(addresses.into_iter().collect())
}

pub(super) fn scoped_transcript_query_dependency_addresses(
    scoped_json: &BTreeMap<(String, String), Value>,
    namespaces: &BTreeSet<&str>,
    scope: &crate::StoreScopedProjectionScope,
) -> Result<Vec<(String, String)>> {
    let Some(mounted_subject_id) = scope.mounted_subject_id() else {
        return Ok(Vec::new());
    };
    let mut addresses = BTreeSet::new();
    for ((namespace, _), value) in scoped_json {
        match namespace.as_str() {
            TRANSCRIPT_CATALOG_ROOT_NAMESPACE => {
                let root = bm_core::compact_runtime::json::from_value::<TranscriptCatalogRootV1>(
                    value.clone(),
                )
                .map_err(|error| {
                    Error::config("store_scoped_projection", format!("catalog root: {error}"))
                })?;
                if root.memory_space_id != scope.memory_space_id
                    || root.mounted_subject_id != mounted_subject_id
                {
                    return Err(Error::config(
                        "store_scoped_projection",
                        "transcript catalog root is outside projection scope",
                    ));
                }
                if namespaces.contains(TRANSCRIPT_CATALOG_PAGE_NAMESPACE) {
                    addresses.extend((0..root.page_count).map(|page_id| {
                        (
                            TRANSCRIPT_CATALOG_PAGE_NAMESPACE.to_string(),
                            catalog_page_key(
                                &root.memory_space_id,
                                &root.mounted_subject_id,
                                root.channel_id.as_deref(),
                                page_id,
                            ),
                        )
                    }));
                }
            }
            TRANSCRIPT_CATALOG_PAGE_NAMESPACE => {
                let page = bm_core::compact_runtime::json::from_value::<TranscriptCatalogPageV1>(
                    value.clone(),
                )
                .map_err(|error| {
                    Error::config("store_scoped_projection", format!("catalog page: {error}"))
                })?;
                page.validate()?;
                for head in page.heads {
                    if namespaces.contains(TRANSCRIPT_CATALOG_ROOT_NAMESPACE) {
                        addresses.insert((
                            TRANSCRIPT_CATALOG_ROOT_NAMESPACE.to_string(),
                            catalog_root_key(
                                &head.key.memory_space_id,
                                &head.mounted_subject_id,
                                Some(&head.key.channel_id),
                            ),
                        ));
                    }
                    if namespaces.contains(CONVERSATION_RECALL_MANIFEST_NAMESPACE) {
                        addresses.insert((
                            CONVERSATION_RECALL_MANIFEST_NAMESPACE.to_string(),
                            ConversationRecallManifest::build(
                                1,
                                &head.key.memory_space_id,
                                &head.mounted_subject_id,
                                &head.key.channel_id,
                                &head.key.conversation_id,
                                0,
                                0,
                            )?
                            .physical_key,
                        ));
                    }
                }
            }
            CONVERSATION_RECALL_MANIFEST_NAMESPACE => {
                let manifest = bm_core::compact_runtime::json::from_value::<
                    ConversationRecallManifest,
                >(value.clone())
                .map_err(|error| {
                    Error::config(
                        "store_scoped_projection",
                        format!("conversation head: {error}"),
                    )
                })?;
                if namespaces.contains(CONVERSATION_TRANSCRIPT_PAGE_NAMESPACE) {
                    for page_id in 0..manifest.page_count {
                        addresses.insert((
                            CONVERSATION_TRANSCRIPT_PAGE_NAMESPACE.to_string(),
                            ConversationTranscriptPageIndex::build(
                                1,
                                &manifest.memory_space_id,
                                &manifest.mounted_subject_id,
                                &manifest.channel_id,
                                &manifest.conversation_id,
                                &format!("{page_id:020}"),
                                std::iter::empty(),
                            )?
                            .physical_key,
                        ));
                    }
                }
            }
            "conversation_transcript" => {
                let record = bm_core::compact_runtime::json::from_value::<TranscriptTurnRecord>(
                    value.clone(),
                )
                .map_err(|error| {
                    Error::config("store_scoped_projection", format!("transcript: {error}"))
                })?;
                if namespaces.contains(CONVERSATION_TRANSCRIPT_AUX_MANIFEST_NAMESPACE) {
                    addresses.insert((
                        CONVERSATION_TRANSCRIPT_AUX_MANIFEST_NAMESPACE.to_string(),
                        ConversationTranscriptAuxManifest::build(
                            1,
                            &record.key.memory_space_id,
                            &record.subject,
                            &record.key.channel_id,
                            &record.key.conversation_id,
                            &record.turn_id,
                            std::iter::empty(),
                        )?
                        .physical_key,
                    ));
                }
                for (locator, content, _) in message_locators(&record) {
                    if namespaces.contains(TRANSCRIPT_SEARCH_MESSAGE_MANIFEST_NAMESPACE) {
                        addresses.insert((
                            TRANSCRIPT_SEARCH_MESSAGE_MANIFEST_NAMESPACE.to_string(),
                            search_message_manifest_key(&locator),
                        ));
                    }
                    if namespaces.contains(TRANSCRIPT_TIME_ROOT_NAMESPACE) {
                        addresses.insert((
                            TRANSCRIPT_TIME_ROOT_NAMESPACE.to_string(),
                            time_root_key(
                                &record.key,
                                &record.subject,
                                locator.observed_at / 86_400,
                            ),
                        ));
                    }
                    if record.is_searchable_for_presentation()
                        && namespaces.contains(TRANSCRIPT_SEARCH_ROOT_NAMESPACE)
                    {
                        for term in TranscriptSearchNormalizerV1::index_terms(
                            content,
                            MAX_TRANSCRIPT_INDEX_TERMS_PER_MESSAGE,
                        )? {
                            addresses.insert((
                                TRANSCRIPT_SEARCH_ROOT_NAMESPACE.to_string(),
                                search_root_key(
                                    &record.key.memory_space_id,
                                    &record.subject,
                                    &term_digest(&term),
                                ),
                            ));
                        }
                    }
                }
            }
            TRANSCRIPT_TIME_ROOT_NAMESPACE => {
                let root =
                    bm_core::compact_runtime::json::from_value::<TranscriptTimePostingRootV1>(
                        value.clone(),
                    )
                    .map_err(|error| {
                        Error::config("store_scoped_projection", format!("time root: {error}"))
                    })?;
                if namespaces.contains(TRANSCRIPT_TIME_POSTING_NAMESPACE) {
                    addresses.extend((0..root.page_count).map(|page_id| {
                        (
                            TRANSCRIPT_TIME_POSTING_NAMESPACE.to_string(),
                            time_posting_key(
                                &root.key,
                                &root.mounted_subject_id,
                                root.utc_day,
                                page_id,
                            ),
                        )
                    }));
                }
            }
            TRANSCRIPT_SEARCH_ROOT_NAMESPACE => {
                let root = bm_core::compact_runtime::json::from_value::<
                    TranscriptSearchPostingRootV1,
                >(value.clone())
                .map_err(|error| {
                    Error::config("store_scoped_projection", format!("search root: {error}"))
                })?;
                if namespaces.contains(TRANSCRIPT_SEARCH_POSTING_NAMESPACE) {
                    addresses.extend((0..root.page_count).map(|page_id| {
                        (
                            TRANSCRIPT_SEARCH_POSTING_NAMESPACE.to_string(),
                            search_posting_key(
                                &root.memory_space_id,
                                &root.mounted_subject_id,
                                &root.term_digest,
                                page_id,
                            ),
                        )
                    }));
                }
            }
            _ => {}
        }
    }
    Ok(addresses.into_iter().collect())
}

pub(crate) fn validate_typed_recall_manifest_closure(
    manifest_namespace: &str,
    manifest_key: &str,
    manifest_value: &Value,
    scope: &crate::StoreScopedProjectionScope,
    mut read_json: impl FnMut(&str, &str) -> Result<Option<Value>>,
    mut read_blob: impl FnMut(&str, &str) -> Result<Option<Vec<u8>>>,
) -> Result<()> {
    let mounted_subject_id = scope.mounted_subject_id().ok_or_else(|| {
        Error::config(
            "typed_recall_manifest_closure",
            "typed recall manifests require a subject physical owner",
        )
    })?;
    let entries = typed_recall_manifest_entries_for_scope(
        manifest_namespace,
        manifest_key,
        manifest_value,
        scope,
    )?;

    for entry in entries {
        validate_recall_owner_namespace(manifest_namespace, &entry)?;
        let owner_kind = match entry.kind {
            crate::store_internal::recall_index::RecallIndexAddressKind::Json => "json",
            crate::store_internal::recall_index::RecallIndexAddressKind::Blob => "blob",
        };
        let binding_key = recall_owner_scope_binding_key(owner_kind, &entry.namespace, &entry.key)?;
        let binding_value = read_json(RECALL_OWNER_SCOPE_BINDING_NAMESPACE, &binding_key)?
            .ok_or_else(|| {
                Error::config(
                    "typed_recall_manifest_closure",
                    format!(
                        "recall owner {}/{} is missing its scope binding",
                        entry.namespace, entry.key
                    ),
                )
            })?;
        let binding =
            bm_core::compact_runtime::json::from_value::<RecallOwnerScopeBinding>(binding_value)
                .map_err(|error| {
                    Error::config(
                        "typed_recall_manifest_closure",
                        format!("recall owner scope binding decode failed: {error}"),
                    )
                })?;
        binding.validate()?;
        if binding.physical_key != binding_key
            || binding.memory_space_id != scope.memory_space_id
            || binding.mounted_subject_id != mounted_subject_id
            || binding.owner_kind != owner_kind
            || binding.owner_namespace != entry.namespace
            || binding.owner_key != entry.key
            || binding.owner_content_sha256 != entry.content_sha256
        {
            return Err(Error::config(
                "typed_recall_manifest_closure",
                "recall owner binding differs from the exact manifest entry and subject scope",
            ));
        }
        let owner_bytes = match entry.kind {
            crate::store_internal::recall_index::RecallIndexAddressKind::Json => {
                let owner = read_json(&entry.namespace, &entry.key)?.ok_or_else(|| {
                    Error::config(
                        "typed_recall_manifest_closure",
                        format!(
                            "manifested JSON owner {}/{} is missing",
                            entry.namespace, entry.key
                        ),
                    )
                })?;
                validate_canonical_recall_json_owner(
                    manifest_namespace,
                    &entry.namespace,
                    &entry.key,
                    &owner,
                    scope,
                )?;
                bm_core::compact_runtime::json::to_vec(&owner).map_err(|error| {
                    Error::config("typed_recall_manifest_closure", error.to_string())
                })?
            }
            crate::store_internal::recall_index::RecallIndexAddressKind::Blob => {
                read_blob(&entry.namespace, &entry.key)?.ok_or_else(|| {
                    Error::config(
                        "typed_recall_manifest_closure",
                        format!(
                            "manifested blob owner {}/{} is missing",
                            entry.namespace, entry.key
                        ),
                    )
                })?
            }
        };
        let actual_digest = format!("sha256:{:x}", Sha256::digest(&owner_bytes));
        if actual_digest != entry.content_sha256 {
            return Err(Error::config(
                "typed_recall_manifest_closure",
                format!(
                    "manifested owner {}/{} content digest mismatch",
                    entry.namespace, entry.key
                ),
            ));
        }
    }
    Ok(())
}

pub(super) fn typed_recall_manifest_entries_for_scope(
    manifest_namespace: &str,
    manifest_key: &str,
    manifest_value: &Value,
    scope: &crate::StoreScopedProjectionScope,
) -> Result<Vec<crate::store_internal::recall_index::RecallIndexAddress>> {
    let expected_subject_id = scope.mounted_subject_id().ok_or_else(|| {
        Error::config(
            "typed_recall_manifest_closure",
            "typed recall manifests require a subject physical owner",
        )
    })?;
    let (memory_space_id, mounted_subject_id, entries) =
        decode_typed_recall_manifest_scope(manifest_namespace, manifest_key, manifest_value)?;
    if memory_space_id != scope.memory_space_id
        || mounted_subject_id
            .as_deref()
            .is_some_and(|subject_id| subject_id != expected_subject_id)
    {
        return Err(Error::config(
            "typed_recall_manifest_closure",
            "typed recall manifest differs from the exact projection scope",
        ));
    }
    Ok(entries)
}

pub(super) fn decode_typed_recall_manifest_scope(
    manifest_namespace: &str,
    manifest_key: &str,
    manifest_value: &Value,
) -> Result<(
    String,
    Option<String>,
    Vec<crate::store_internal::recall_index::RecallIndexAddress>,
)> {
    match manifest_namespace {
        CONVERSATION_RECALL_MANIFEST_NAMESPACE => {
            let manifest = crate::store_internal::recall_index::decode_typed_recall_index::<
                ConversationRecallManifest,
            >(manifest_key, manifest_value.clone())?;
            Ok((
                manifest.memory_space_id,
                Some(manifest.mounted_subject_id),
                Vec::new(),
            ))
        }
        CONVERSATION_TRANSCRIPT_PAGE_NAMESPACE => {
            let manifest = crate::store_internal::recall_index::decode_typed_recall_index::<
                ConversationTranscriptPageIndex,
            >(manifest_key, manifest_value.clone())?;
            Ok((
                manifest.memory_space_id,
                Some(manifest.mounted_subject_id),
                manifest.entries,
            ))
        }
        CONVERSATION_TRANSCRIPT_AUX_MANIFEST_NAMESPACE => {
            let manifest = crate::store_internal::recall_index::decode_typed_recall_index::<
                ConversationTranscriptAuxManifest,
            >(manifest_key, manifest_value.clone())?;
            Ok((
                manifest.memory_space_id,
                Some(manifest.mounted_subject_id),
                manifest.entries,
            ))
        }
        ARCHIVE_RECALL_MANIFEST_NAMESPACE => {
            let manifest = crate::store_internal::recall_index::decode_typed_recall_index::<
                ArchiveRecallManifest,
            >(manifest_key, manifest_value.clone())?;
            Ok((
                manifest.memory_space_id,
                Some(manifest.mounted_subject_id),
                manifest.entries,
            ))
        }
        CONTINUITY_CAPSULE_SCOPE_INDEX_NAMESPACE => {
            let manifest = crate::store_internal::recall_index::decode_typed_recall_index::<
                crate::store_internal::recall_index::ContinuityCapsuleScopeIndex,
            >(manifest_key, manifest_value.clone())?;
            Ok((manifest.memory_space_id, None, manifest.entries))
        }
        ACTIVE_TASK_RUN_BY_CHAT_INDEX_NAMESPACE => {
            let manifest = crate::store_internal::recall_index::decode_typed_recall_index::<
                crate::store_internal::recall_index::ActiveTaskRunByChatIndex,
            >(manifest_key, manifest_value.clone())?;
            Ok((manifest.memory_space_id, None, manifest.entries))
        }
        TASK_LEARNING_BY_CHAT_INDEX_NAMESPACE => {
            let manifest = crate::store_internal::recall_index::decode_typed_recall_index::<
                crate::store_internal::recall_index::TaskLearningByChatIndex,
            >(manifest_key, manifest_value.clone())?;
            Ok((manifest.memory_space_id, None, manifest.entries))
        }
        _ => Err(Error::config(
            "typed_recall_manifest_closure",
            format!("unsupported typed recall manifest namespace {manifest_namespace}"),
        )),
    }
}

pub(super) fn validate_recall_owner_namespace(
    manifest_namespace: &str,
    entry: &crate::store_internal::recall_index::RecallIndexAddress,
) -> Result<()> {
    let allowed = match manifest_namespace {
        CONVERSATION_RECALL_MANIFEST_NAMESPACE => false,
        CONVERSATION_TRANSCRIPT_PAGE_NAMESPACE => entry.namespace == "conversation_transcript",
        CONVERSATION_TRANSCRIPT_AUX_MANIFEST_NAMESPACE => matches!(
            entry.namespace.as_str(),
            "conversation_transcript_attr" | "conversation_transcript_derived_ref"
        ),
        ARCHIVE_RECALL_MANIFEST_NAMESPACE => matches!(
            entry.namespace.as_str(),
            "session"
                | "session_summary"
                | "active_work"
                | "turn_ledger"
                | "conversation_transcript_alias"
                | "daily"
                | "memory"
        ),
        CONTINUITY_CAPSULE_SCOPE_INDEX_NAMESPACE => entry.namespace == "continuity_capsule",
        ACTIVE_TASK_RUN_BY_CHAT_INDEX_NAMESPACE => entry.namespace == "task_run",
        TASK_LEARNING_BY_CHAT_INDEX_NAMESPACE => entry.namespace == "task_learning",
        _ => false,
    };
    if allowed {
        Ok(())
    } else {
        Err(Error::config(
            "typed_recall_manifest_closure",
            format!(
                "typed recall manifest {manifest_namespace} cannot own namespace {}",
                entry.namespace
            ),
        ))
    }
}

pub(super) fn validate_canonical_recall_json_owner(
    manifest_namespace: &str,
    owner_namespace: &str,
    owner_key: &str,
    owner: &Value,
    scope: &crate::StoreScopedProjectionScope,
) -> Result<()> {
    let mounted_subject_id = scope.mounted_subject_id().ok_or_else(|| {
        Error::config(
            "typed_recall_manifest_closure",
            "recall JSON owners require a subject physical owner",
        )
    })?;
    if matches!(
        manifest_namespace,
        CONVERSATION_TRANSCRIPT_PAGE_NAMESPACE | CONVERSATION_TRANSCRIPT_AUX_MANIFEST_NAMESPACE
    ) {
        return crate::store_internal::platform::validate_conversation_recall_owner_for_scope(
            owner_namespace,
            owner_key,
            owner,
            &scope.memory_space_id,
            mounted_subject_id,
        );
    }
    if owner_namespace == "conversation_transcript_alias" {
        let alias = bm_core::compact_runtime::json::from_value::<
            bm_core::memory::TranscriptConversationAlias,
        >(owner.clone())
        .map_err(|error| {
            Error::config(
                "typed_recall_manifest_closure",
                format!("conversation alias decode failed: {error}"),
            )
        })?;
        if alias.memory_space_id != scope.memory_space_id
            || alias.mounted_subject_id != mounted_subject_id
            || alias.storage_key() != owner_key
        {
            return Err(Error::config(
                "typed_recall_manifest_closure",
                "conversation alias key or exact subject scope is not canonical",
            ));
        }
    }
    Ok(())
}

pub(crate) fn scoped_projection_root_addresses(
    json_namespaces: &[String],
    scope: &crate::StoreScopedProjectionScope,
) -> Result<Vec<(String, String)>> {
    let namespaces = json_namespaces
        .iter()
        .map(String::as_str)
        .collect_btree_set();
    let mut addresses = BTreeSet::new();
    let runtime_skill_selected = namespaces.contains(RUNTIME_SKILL_RECORD_NAMESPACE)
        || namespaces.contains(RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE);
    if runtime_skill_selected {
        if !namespaces.contains(RUNTIME_SKILL_RECORD_NAMESPACE)
            || !namespaces.contains(RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE)
        {
            return Err(Error::config(
                "store_scoped_projection",
                "runtime-skill projection requires its scope manifest and owner-record namespaces",
            ));
        }
        addresses.insert((
            RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE.to_string(),
            runtime_skill_scope_manifest_key(
                &scope.memory_space_id,
                &scope.runtime_skill_owning_scope(),
            )?,
        ));
    }
    let Some(mounted_subject_id) = scope.mounted_subject_id() else {
        return Ok(addresses.into_iter().collect());
    };
    let experience_namespaces = [
        AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
        AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE,
        AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE,
    ];
    if experience_namespaces
        .iter()
        .any(|namespace| namespaces.contains(namespace))
    {
        if !experience_namespaces
            .iter()
            .all(|namespace| namespaces.contains(namespace))
        {
            return Err(Error::config(
                "store_scoped_projection",
                "Agent Tool projection requires material, head, and scope namespaces",
            ));
        }
        addresses.insert((
            AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE.into(),
            agent_tool_experience_scope_manifest_key(
                &scope.memory_space_id,
                &AgentToolExperienceOwningScopeV1::Subject {
                    mounted_subject_id: mounted_subject_id.to_string(),
                },
            )?,
        ));
    }
    let long_term_owner_id = scope.memory_space_id.as_str();
    let long_term_selected = namespaces.contains(LONG_TERM_VERSION_MATERIAL_NAMESPACE)
        || namespaces.contains(LONG_TERM_HEAD_MANIFEST_NAMESPACE)
        || namespaces.contains(LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE);
    if long_term_selected {
        if !namespaces.contains(LONG_TERM_VERSION_MATERIAL_NAMESPACE)
            || !namespaces.contains(LONG_TERM_HEAD_MANIFEST_NAMESPACE)
            || !namespaces.contains(LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE)
        {
            return Err(Error::config(
                "store_scoped_projection",
                "long-term projection requires scope-manifest, head-manifest, and material namespaces",
            ));
        }
        addresses.insert((
            LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE.to_string(),
            long_term_version_scope_manifest_key(&scope.memory_space_id, long_term_owner_id)?,
        ));
    }
    if namespaces.contains("archive_recall_manifests") {
        let manifest = ArchiveRecallManifest::build(
            1,
            &scope.memory_space_id,
            mounted_subject_id,
            std::iter::empty(),
        )?;
        addresses.insert((
            ArchiveRecallManifest::NAMESPACE.to_string(),
            manifest.physical_key,
        ));
    }
    if namespaces.contains(MEMORY_FACET_POSTING_NAMESPACE) {
        for facet_scope_id in [long_term_owner_id, mounted_subject_id] {
            addresses.insert((
                MEMORY_FACET_POSTING_NAMESPACE.to_string(),
                memory_facet_manifest_key(&scope.memory_space_id, facet_scope_id)
                    .map_err(|error| Error::config("store_scoped_projection", error.to_string()))?,
            ));
        }
    }
    if namespaces.contains("memory_graph_manifests") {
        addresses.insert((
            "memory_graph_manifests".to_string(),
            memory_graph_scope_manifest_key(&scope.memory_space_id, mounted_subject_id),
        ));
    }
    if namespaces.contains(GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE) {
        addresses.insert((
            GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE.to_string(),
            governed_evidence_source_claim_manifest_key(
                &scope.memory_space_id,
                mounted_subject_id,
            )?,
        ));
    }
    if namespaces.contains(CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE) {
        addresses.insert((
            CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE.to_string(),
            control_plane_scope_manifest_key(&scope.memory_space_id, long_term_owner_id)?,
        ));
    }
    let transcript_query_selected = [
        TRANSCRIPT_CATALOG_PAGE_NAMESPACE,
        TRANSCRIPT_CATALOG_ROOT_NAMESPACE,
        TRANSCRIPT_TIME_POSTING_NAMESPACE,
        TRANSCRIPT_TIME_ROOT_NAMESPACE,
        TRANSCRIPT_SEARCH_POSTING_NAMESPACE,
        TRANSCRIPT_SEARCH_ROOT_NAMESPACE,
        TRANSCRIPT_SEARCH_MESSAGE_MANIFEST_NAMESPACE,
        TRANSCRIPT_QUERY_KEYRING_NAMESPACE,
    ]
    .into_iter()
    .any(|namespace| namespaces.contains(namespace));
    if transcript_query_selected {
        addresses.insert((
            TRANSCRIPT_CATALOG_ROOT_NAMESPACE.to_string(),
            catalog_root_key(&scope.memory_space_id, mounted_subject_id, None),
        ));
        addresses.insert((
            TRANSCRIPT_QUERY_KEYRING_NAMESPACE.to_string(),
            keyring_key(&scope.memory_space_id),
        ));
    }
    Ok(addresses.into_iter().collect())
}

pub(super) fn scoped_relationship_dependency_addresses(
    scoped_json: &BTreeMap<(String, String), Value>,
    namespaces: &BTreeSet<&str>,
) -> Result<Vec<(String, String)>> {
    let mut relationship_ids = BTreeSet::new();
    for ((namespace, _), value) in scoped_json {
        match namespace.as_str() {
            "relationship_portfolio" => {
                let portfolio =
                    bm_core::compact_runtime::json::from_value::<RelationshipPortfolio>(
                        value.clone(),
                    )
                    .map_err(|error| {
                        Error::config(
                            "store_scoped_projection",
                            format!("relationship portfolio: {error}"),
                        )
                    })?;
                relationship_ids.extend(portfolio.entries.into_iter().filter_map(|entry| {
                    let scope_id = entry.scope_id.trim();
                    (!scope_id.is_empty()).then(|| scope_id.to_string())
                }));
            }
            "relationship_topology" => {
                let topology = bm_core::compact_runtime::json::from_value::<RelationshipTopology>(
                    value.clone(),
                )
                .map_err(|error| {
                    Error::config(
                        "store_scoped_projection",
                        format!("relationship topology: {error}"),
                    )
                })?;
                relationship_ids.extend(topology.entries.into_iter().filter_map(|entry| {
                    let scope_id = entry.scope_id.trim();
                    (!scope_id.is_empty()).then(|| scope_id.to_string())
                }));
            }
            _ => {}
        }
    }
    let mut addresses = BTreeSet::new();
    for namespace in [
        "relationship_constitution",
        "world_sense",
        "outer_voice",
        "mental_privacy",
    ] {
        if namespaces.contains(namespace) {
            addresses.extend(
                relationship_ids
                    .iter()
                    .cloned()
                    .map(|key| (namespace.to_string(), key)),
            );
        }
    }
    Ok(addresses.into_iter().collect())
}

pub(super) fn scoped_manifest_dependency_addresses(
    scoped_json: &BTreeMap<(String, String), Value>,
    namespaces: &BTreeSet<&str>,
    scope: &crate::StoreScopedProjectionScope,
) -> Result<Vec<(String, String)>> {
    let mut addresses = BTreeSet::new();
    for ((namespace, key), value) in scoped_json {
        match namespace.as_str() {
            LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE => {
                let long_term_owner_id = scope.memory_space_id.as_str();
                let manifest = bm_core::compact_runtime::json::from_value::<
                    LongTermMemoryVersionScopeManifest,
                >(value.clone())
                .map_err(|error| {
                    Error::config(
                        "store_scoped_projection",
                        format!("long-term scope manifest: {error}"),
                    )
                })?;
                if manifest.physical_key != *key
                    || manifest.memory_space_id != scope.memory_space_id
                    || manifest.factual_owner_id != long_term_owner_id
                    || long_term_version_scope_manifest_key(
                        &manifest.memory_space_id,
                        &manifest.factual_owner_id,
                    )? != *key
                {
                    return Err(Error::config(
                        "store_scoped_projection",
                        "long-term scope manifest differs from the exact projection scope",
                    ));
                }
                if namespaces.contains(LONG_TERM_HEAD_MANIFEST_NAMESPACE) {
                    addresses.extend(manifest.head_bindings.into_iter().map(|binding| {
                        (
                            LONG_TERM_HEAD_MANIFEST_NAMESPACE.to_string(),
                            binding.head_physical_key,
                        )
                    }));
                }
                if namespaces.contains(bm_core::memory::LONG_TERM_CONTROL_REVISION_NAMESPACE) {
                    addresses.extend(manifest.transition_bindings.into_iter().map(|binding| {
                        (
                            bm_core::memory::LONG_TERM_CONTROL_REVISION_NAMESPACE.to_string(),
                            binding.control_revision_physical_key,
                        )
                    }));
                }
            }
            LONG_TERM_HEAD_MANIFEST_NAMESPACE => {
                let long_term_owner_id = scope.memory_space_id.as_str();
                let head =
                    bm_core::compact_runtime::json::from_value::<LongTermMemoryHeadManifest>(
                        value.clone(),
                    )
                    .map_err(|error| {
                        Error::config(
                            "store_scoped_projection",
                            format!("long-term head manifest: {error}"),
                        )
                    })?;
                if head.memory_space_id != scope.memory_space_id
                    || head.factual_owner_id != long_term_owner_id
                    || long_term_version_head_key(
                        &head.memory_space_id,
                        &head.factual_owner_id,
                        &head.owner_ref,
                    )? != *key
                {
                    return Err(Error::config(
                        "store_scoped_projection",
                        "long-term head manifest differs from the exact projection scope",
                    ));
                }
                if namespaces.contains(LONG_TERM_VERSION_MATERIAL_NAMESPACE) {
                    for retained in head.retained_revision_digests {
                        addresses.insert((
                            LONG_TERM_VERSION_MATERIAL_NAMESPACE.to_string(),
                            long_term_version_material_key(
                                &head.memory_space_id,
                                &head.factual_owner_id,
                                &head.owner_ref,
                                retained.owner_revision,
                            )?,
                        ));
                    }
                }
            }
            RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE => {
                let manifest = bm_core::compact_runtime::json::from_value::<
                    RuntimeSkillScopeManifest,
                >(value.clone())
                .map_err(|error| {
                    Error::config(
                        "store_scoped_projection",
                        format!("runtime-skill scope manifest: {error}"),
                    )
                })?;
                if manifest.physical_key != *key
                    || manifest.memory_space_id != scope.memory_space_id
                    || manifest.owning_scope != scope.runtime_skill_owning_scope()
                    || runtime_skill_scope_manifest_key(
                        &manifest.memory_space_id,
                        &manifest.owning_scope,
                    )? != *key
                {
                    return Err(Error::config(
                        "store_scoped_projection",
                        "runtime-skill manifest differs from the exact projection scope",
                    ));
                }
                if namespaces.contains(RUNTIME_SKILL_RECORD_NAMESPACE) {
                    addresses.extend(manifest.owner_bindings.into_iter().map(|binding| {
                        (
                            RUNTIME_SKILL_RECORD_NAMESPACE.to_string(),
                            binding.owner_physical_key,
                        )
                    }));
                }
            }
            namespace
                if thick_plane_scope::append_thick_scoped_projection_addresses(
                    namespace,
                    key,
                    value,
                    scope,
                    &namespaces,
                    &mut addresses,
                )? => {}
            CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE => {
                let manifest = bm_core::compact_runtime::json::from_value::<
                    ControlPlaneScopeManifest,
                >(value.clone())
                .map_err(|error| {
                    Error::config(
                        "store_scoped_projection",
                        format!("control-plane manifest decode: {error}"),
                    )
                })?;
                manifest.validate(usize::MAX)?;
                let long_term_owner_id = scope.memory_space_id.as_str();
                if manifest.memory_space_id != scope.memory_space_id
                    || manifest.mounted_subject_id != long_term_owner_id
                {
                    return Err(Error::config(
                        "store_scoped_projection",
                        "control-plane manifest differs from the exact projection scope",
                    ));
                }
                addresses.extend(
                    manifest
                        .entries
                        .into_iter()
                        .filter(|entry| namespaces.contains(entry.namespace.as_str()))
                        .map(|entry| (entry.namespace, entry.key)),
                );
            }
            _ => {}
        }
    }
    Ok(addresses.into_iter().collect())
}

pub(super) fn scoped_typed_recall_index_addresses(
    scoped_json: &BTreeMap<(String, String), Value>,
    namespaces: &BTreeSet<&str>,
    scope: &crate::StoreScopedProjectionScope,
) -> Result<Vec<(String, String)>> {
    let mut addresses = BTreeSet::new();
    for ((namespace, key), value) in scoped_json {
        if namespace == "conversation_transcript_alias" {
            let mounted_subject_id = scope.mounted_subject_id().ok_or_else(|| {
                Error::config(
                    "store_scoped_projection",
                    "conversation aliases require a subject physical owner",
                )
            })?;
            let alias = bm_core::compact_runtime::json::from_value::<
                bm_core::memory::TranscriptConversationAlias,
            >(value.clone())
            .map_err(|error| {
                Error::config(
                    "store_scoped_projection",
                    format!("conversation alias decode: {error}"),
                )
            })?;
            if alias.storage_key() != *key {
                return Err(Error::config(
                    "store_scoped_projection",
                    "conversation alias storage key is not canonical",
                ));
            }
            if alias.memory_space_id != scope.memory_space_id
                || alias.mounted_subject_id != mounted_subject_id
            {
                return Err(Error::config(
                    "store_scoped_projection",
                    "conversation alias differs from the exact projection scope",
                ));
            }
            if namespaces.contains(CONVERSATION_RECALL_MANIFEST_NAMESPACE) {
                addresses.insert((
                    CONVERSATION_RECALL_MANIFEST_NAMESPACE.to_string(),
                    ConversationRecallManifest::build(
                        1,
                        &alias.memory_space_id,
                        &alias.mounted_subject_id,
                        &alias.channel_id,
                        &alias.conversation_id,
                        0,
                        0,
                    )?
                    .physical_key,
                ));
            }
            continue;
        }
        if !matches!(
            namespace.as_str(),
            CONVERSATION_RECALL_MANIFEST_NAMESPACE
                | CONVERSATION_TRANSCRIPT_PAGE_NAMESPACE
                | CONVERSATION_TRANSCRIPT_AUX_MANIFEST_NAMESPACE
                | ARCHIVE_RECALL_MANIFEST_NAMESPACE
                | CONTINUITY_CAPSULE_SCOPE_INDEX_NAMESPACE
                | ACTIVE_TASK_RUN_BY_CHAT_INDEX_NAMESPACE
                | TASK_LEARNING_BY_CHAT_INDEX_NAMESPACE
        ) {
            continue;
        }
        let entries = typed_recall_manifest_entries_for_scope(namespace, key, value, scope)?;
        for entry in entries {
            validate_recall_owner_namespace(namespace, &entry)?;
            let owner_kind = match entry.kind {
                crate::store_internal::recall_index::RecallIndexAddressKind::Json => "json",
                crate::store_internal::recall_index::RecallIndexAddressKind::Blob => "blob",
            };
            if namespaces.contains(entry.namespace.as_str()) {
                addresses.insert((entry.namespace.clone(), entry.key.clone()));
                addresses.insert((
                    RECALL_OWNER_SCOPE_BINDING_NAMESPACE.to_string(),
                    recall_owner_scope_binding_key(owner_kind, &entry.namespace, &entry.key)?,
                ));
            }
        }
    }
    Ok(addresses.into_iter().collect())
}

pub(crate) fn validate_scoped_recall_manifest_documents(
    json: &BTreeMap<(String, String), Value>,
    blobs: &BTreeMap<(String, String), Vec<u8>>,
    scope: &crate::StoreScopedProjectionScope,
) -> Result<()> {
    for ((namespace, key), value) in json {
        if !matches!(
            namespace.as_str(),
            CONVERSATION_RECALL_MANIFEST_NAMESPACE
                | CONVERSATION_TRANSCRIPT_PAGE_NAMESPACE
                | CONVERSATION_TRANSCRIPT_AUX_MANIFEST_NAMESPACE
                | ARCHIVE_RECALL_MANIFEST_NAMESPACE
                | CONTINUITY_CAPSULE_SCOPE_INDEX_NAMESPACE
                | ACTIVE_TASK_RUN_BY_CHAT_INDEX_NAMESPACE
                | TASK_LEARNING_BY_CHAT_INDEX_NAMESPACE
        ) {
            continue;
        }
        validate_typed_recall_manifest_closure(
            namespace,
            key,
            value,
            scope,
            |owner_namespace, owner_key| {
                Ok(json
                    .get(&(owner_namespace.to_string(), owner_key.to_string()))
                    .cloned())
            },
            |owner_namespace, owner_key| {
                Ok(blobs
                    .get(&(owner_namespace.to_string(), owner_key.to_string()))
                    .cloned())
            },
        )?;
    }
    Ok(())
}

pub(crate) fn validate_snapshot_recall_manifest_documents(
    json: &BTreeMap<(String, String), Value>,
    blobs: &BTreeMap<(String, String), Vec<u8>>,
) -> Result<()> {
    for ((namespace, key), value) in json {
        if !matches!(
            namespace.as_str(),
            CONVERSATION_RECALL_MANIFEST_NAMESPACE
                | CONVERSATION_TRANSCRIPT_PAGE_NAMESPACE
                | CONVERSATION_TRANSCRIPT_AUX_MANIFEST_NAMESPACE
                | ARCHIVE_RECALL_MANIFEST_NAMESPACE
                | CONTINUITY_CAPSULE_SCOPE_INDEX_NAMESPACE
                | ACTIVE_TASK_RUN_BY_CHAT_INDEX_NAMESPACE
                | TASK_LEARNING_BY_CHAT_INDEX_NAMESPACE
        ) {
            continue;
        }
        let (memory_space_id, explicit_subject_id, entries) =
            decode_typed_recall_manifest_scope(namespace, key, value)?;
        let mounted_subject_id = match explicit_subject_id {
            Some(subject_id) => subject_id,
            None => {
                let Some(first_entry) = entries.first() else {
                    continue;
                };
                let owner_kind = match first_entry.kind {
                    crate::store_internal::recall_index::RecallIndexAddressKind::Json => "json",
                    crate::store_internal::recall_index::RecallIndexAddressKind::Blob => "blob",
                };
                let binding_key = recall_owner_scope_binding_key(
                    owner_kind,
                    &first_entry.namespace,
                    &first_entry.key,
                )?;
                let binding_value = json
                    .get(&(
                        RECALL_OWNER_SCOPE_BINDING_NAMESPACE.to_string(),
                        binding_key,
                    ))
                    .ok_or_else(|| {
                        Error::config(
                            "typed_recall_manifest_closure",
                            "recall manifest owner is missing its scope binding",
                        )
                    })?;
                let binding =
                    bm_core::compact_runtime::json::from_value::<RecallOwnerScopeBinding>(
                        binding_value.clone(),
                    )
                    .map_err(|error| {
                        Error::config(
                            "typed_recall_manifest_closure",
                            format!("recall owner scope binding decode failed: {error}"),
                        )
                    })?;
                binding.validate()?;
                binding.mounted_subject_id
            }
        };
        let scope =
            crate::StoreScopedProjectionScope::subject(memory_space_id, mounted_subject_id)?;
        validate_typed_recall_manifest_closure(
            namespace,
            key,
            value,
            &scope,
            |owner_namespace, owner_key| {
                Ok(json
                    .get(&(owner_namespace.to_string(), owner_key.to_string()))
                    .cloned())
            },
            |owner_namespace, owner_key| {
                Ok(blobs
                    .get(&(owner_namespace.to_string(), owner_key.to_string()))
                    .cloned())
            },
        )?;
    }
    Ok(())
}
