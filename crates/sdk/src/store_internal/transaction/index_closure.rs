#![allow(unused_imports)]
use super::*;

pub(crate) struct PreconditionIndex<'a> {
    first_any: BTreeMap<(&'a str, &'a str), &'a StoreJsonPrecondition>,
    first_exact: BTreeMap<(&'a str, &'a str), &'a Value>,
    has_absent: BTreeSet<(&'a str, &'a str)>,
}

impl<'a> PreconditionIndex<'a> {
    pub(crate) fn new(preconditions: &'a [StoreJsonPrecondition]) -> Self {
        let mut first_any = BTreeMap::new();
        let mut first_exact = BTreeMap::new();
        let mut has_absent = BTreeSet::new();
        for precondition in preconditions {
            if let Some(addr) = precondition.exact_address() {
                first_any.entry(addr).or_insert(precondition);
            }
            match precondition {
                StoreJsonPrecondition::Exact {
                    namespace,
                    key,
                    value,
                } => {
                    first_exact
                        .entry((namespace.as_str(), key.as_str()))
                        .or_insert(value);
                }
                StoreJsonPrecondition::Absent { namespace, key } => {
                    has_absent.insert((namespace.as_str(), key.as_str()));
                }
                StoreJsonPrecondition::PrefixCount { .. } => {}
            }
        }
        Self {
            first_any,
            first_exact,
            has_absent,
        }
    }

    pub(crate) fn get_any(&self, namespace: &str, key: &str) -> Option<&'a StoreJsonPrecondition> {
        self.first_any.get(&(namespace, key)).copied()
    }

    pub(crate) fn get_exact(&self, namespace: &str, key: &str) -> Option<&'a Value> {
        self.first_exact.get(&(namespace, key)).copied()
    }

    pub(crate) fn has_absent(&self, namespace: &str, key: &str) -> bool {
        self.has_absent.contains(&(namespace, key))
    }

    pub(crate) fn has_exact_value(&self, namespace: &str, key: &str, expected: &Value) -> bool {
        self.first_exact.get(&(namespace, key)) == Some(&expected)
    }
}

pub(crate) fn validate_control_plane_manifest_set(
    json: &BTreeMap<(String, String), Value>,
    max_entries: usize,
) -> Result<()> {
    super::super::platform::validate_unique_governance_policies(json)?;
    let control_namespaces = bm_core::compact_runtime::btree_set([
        "long_term_control_revision",
        "long_term_control_tombstone",
        "long_term_governance_policy",
        "long_term_control_audit",
    ]);
    let actual_addresses = json
        .keys()
        .filter(|(namespace, _)| control_namespaces.contains(namespace.as_str()))
        .cloned()
        .collect_btree_set();
    let mut claimed_addresses = BTreeSet::new();
    let mut manifest_count = 0usize;
    for ((namespace, key), value) in json {
        if namespace != CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE {
            continue;
        }
        manifest_count = manifest_count.saturating_add(1);
        let manifest =
            bm_core::compact_runtime::json::from_value_ref::<ControlPlaneScopeManifest>(value)
                .map_err(|error| {
                    Error::config(
                        "control_plane_scope_manifest",
                        format!("control-plane manifest decode failed: {error}"),
                    )
                })?;
        manifest.validate(max_entries)?;
        let canonical_key = control_plane_scope_manifest_key(
            &manifest.memory_space_id,
            &manifest.mounted_subject_id,
        )?;
        if manifest.physical_key != *key || canonical_key != *key {
            return Err(Error::config(
                "control_plane_scope_manifest",
                "control-plane manifest physical key is not canonical",
            ));
        }
        for entry in &manifest.entries {
            let address = (entry.namespace.clone(), entry.key.clone());
            if !claimed_addresses.insert(address.clone()) {
                return Err(Error::config(
                    "control_plane_scope_manifest",
                    "control-plane document is claimed by multiple scope manifests",
                ));
            }
            let document = json.get(&address).ok_or_else(|| {
                Error::config(
                    "control_plane_scope_manifest",
                    "manifested control-plane document is missing",
                )
            })?;
            entry.validate_value(document)?;
            crate::store_internal::platform::validate_control_document_for_scope(
                &entry.namespace,
                &entry.key,
                document,
                &manifest.memory_space_id,
                &manifest.mounted_subject_id,
            )?;
        }
    }
    if manifest_count == 0 && actual_addresses.is_empty() {
        return Ok(());
    }
    if actual_addresses != claimed_addresses {
        return Err(Error::config(
            "control_plane_scope_manifest",
            "control-plane documents must have one exact typed scope-manifest owner",
        ));
    }
    Ok(())
}

pub(crate) fn validate_scoped_control_plane_documents(
    json: &BTreeMap<(String, String), Value>,
    scope: &crate::StoreScopedProjectionScope,
    max_entries: usize,
) -> Result<()> {
    let control_namespaces = bm_core::compact_runtime::btree_set([
        "long_term_control_revision",
        "long_term_control_tombstone",
        "long_term_governance_policy",
        "long_term_control_audit",
    ]);
    let actual_addresses = json
        .keys()
        .filter(|(namespace, _)| control_namespaces.contains(namespace.as_str()))
        .cloned()
        .collect_btree_set();
    if scope.mounted_subject_id().is_none() {
        if actual_addresses.is_empty()
            && !json
                .keys()
                .any(|(namespace, _)| namespace == CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE)
        {
            return Ok(());
        }
        return Err(Error::config(
            "control_plane_scope_manifest",
            "control-plane documents require a subject projection",
        ));
    }
    let control_owner_id = scope.memory_space_id.as_str();
    let manifest_key = control_plane_scope_manifest_key(&scope.memory_space_id, control_owner_id)?;
    let manifest_value = json.get(&(
        CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE.to_string(),
        manifest_key.clone(),
    ));
    let Some(manifest_value) = manifest_value else {
        if actual_addresses.is_empty() {
            return Ok(());
        }
        return Err(Error::config(
            "control_plane_scope_manifest",
            "control-plane documents require their exact MemorySpace scope manifest",
        ));
    };
    if json
        .keys()
        .filter(|(namespace, _)| namespace == CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE)
        .count()
        != 1
    {
        return Err(Error::config(
            "control_plane_scope_manifest",
            "scoped control-plane projection must contain exactly one scope manifest",
        ));
    }
    validate_control_plane_manifest_set(json, max_entries)?;
    let manifest =
        bm_core::compact_runtime::json::from_value_ref::<ControlPlaneScopeManifest>(manifest_value)
            .map_err(|error| {
                Error::config(
                    "control_plane_scope_manifest",
                    format!("control-plane manifest decode failed: {error}"),
                )
            })?;
    manifest.validate(max_entries)?;
    if manifest.physical_key != manifest_key
        || manifest.memory_space_id != scope.memory_space_id
        || manifest.mounted_subject_id != control_owner_id
    {
        return Err(Error::config(
            "control_plane_scope_manifest",
            "control-plane manifest differs from the exact projection scope",
        ));
    }
    let expected_addresses = manifest
        .entries
        .iter()
        .map(|entry| (entry.namespace.clone(), entry.key.clone()))
        .collect_btree_set();
    if actual_addresses != expected_addresses {
        return Err(Error::config(
            "control_plane_scope_manifest",
            "control-plane projection does not exactly match its manifest closure",
        ));
    }
    Ok(())
}

pub(super) fn scoped_graph_dependency_addresses(
    scoped_json: &BTreeMap<(String, String), Value>,
    namespaces: &BTreeSet<&str>,
) -> Result<Vec<(String, String)>> {
    let mut addresses = BTreeSet::new();
    for ((namespace, _), value) in scoped_json {
        let dependency = match namespace.as_str() {
            bm_core::memory::MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE
                if namespaces.contains(bm_core::memory::MEMORY_GRAPH_NODE_NAMESPACE) =>
            {
                let membership = bm_core::compact_runtime::json::from_value_ref::<
                    bm_core::memory::MemoryGraphNodeMembership,
                >(value)
                .map_err(|error| {
                    Error::config(
                        "store_scoped_projection",
                        format!("graph node membership decode: {error}"),
                    )
                })?;
                Some((
                    bm_core::memory::MEMORY_GRAPH_NODE_NAMESPACE.to_string(),
                    membership.document_key,
                ))
            }
            bm_core::memory::MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE
                if namespaces.contains(bm_core::memory::MEMORY_GRAPH_EDGE_NAMESPACE) =>
            {
                let membership = bm_core::compact_runtime::json::from_value_ref::<
                    bm_core::memory::MemoryGraphEdgeMembership,
                >(value)
                .map_err(|error| {
                    Error::config(
                        "store_scoped_projection",
                        format!("graph edge membership decode: {error}"),
                    )
                })?;
                Some((
                    bm_core::memory::MEMORY_GRAPH_EDGE_NAMESPACE.to_string(),
                    membership.document_key,
                ))
            }
            bm_core::memory::MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE
                if namespaces.contains(bm_core::memory::MEMORY_GRAPH_BACKLINK_NAMESPACE) =>
            {
                let membership = bm_core::compact_runtime::json::from_value_ref::<
                    bm_core::memory::MemoryGraphBacklinkMembership,
                >(value)
                .map_err(|error| {
                    Error::config(
                        "store_scoped_projection",
                        format!("graph backlink membership decode: {error}"),
                    )
                })?;
                Some((
                    bm_core::memory::MEMORY_GRAPH_BACKLINK_NAMESPACE.to_string(),
                    membership.document_key,
                ))
            }
            _ => None,
        };
        if let Some(dependency) = dependency {
            addresses.insert(dependency);
        }
    }
    Ok(addresses.into_iter().collect())
}

#[inline(never)]
pub(crate) fn validate_scoped_projection_post_image<R, P>(
    admission: &StoreTransactionAdmission,
    request: &crate::StoreScopedProjectionReplaceRequest,
    final_kv_entries: usize,
    retained_blob_lengths: R,
    replacement_blob_lengths: P,
    final_event_count: usize,
) -> Result<StoreBackendUsage>
where
    R: IntoIterator<Item = usize>,
    P: IntoIterator<Item = usize>,
{
    let capacity = admission.operation_capacity();
    if request.json_docs.len() > capacity.kv_max_entries
        || request.events.len() > capacity.event_log_max_items
    {
        return Err(store_budget_error(
            "scoped projection replacement exceeds entry capacity",
        ));
    }
    let mut namespaces = BTreeSet::new();
    for namespace in &request.json_namespaces {
        enforce_logical_key_budget(capacity, namespace, "", "store_scoped_projection")?;
        if !namespaces.insert(namespace.as_str()) {
            return Err(Error::config(
                "store_scoped_projection",
                "replacement JSON namespaces contain duplicates",
            ));
        }
    }
    let projection_json = request
        .json_docs
        .iter()
        .map(|doc| ((doc.namespace.clone(), doc.key.clone()), doc.value.clone()))
        .collect_btree_map();
    let owned_addresses = scoped_projection_json_addresses(
        &request.json_namespaces,
        &projection_json,
        &request.scope,
        capacity,
    )?;
    validate_scoped_recall_manifest_documents(&projection_json, &BTreeMap::new(), &request.scope)?;
    validate_scoped_control_plane_documents(
        &projection_json,
        &request.scope,
        capacity.kv_max_entries,
    )?;
    let mut addresses = BTreeSet::new();
    let mut json_event_bytes = 0_usize;
    for doc in &request.json_docs {
        enforce_logical_key_budget(
            capacity,
            &doc.namespace,
            &doc.key,
            "store_scoped_projection",
        )?;
        if !namespaces.contains(doc.namespace.as_str())
            || !addresses.insert((doc.namespace.as_str(), doc.key.as_str()))
            || !owned_addresses.contains(&(doc.namespace.clone(), doc.key.clone()))
        {
            return Err(Error::config(
                "store_scoped_projection",
                "replacement JSON is outside the exact projection scope or duplicated",
            ));
        }
        let remaining = capacity.snapshot_max_bytes.saturating_sub(json_event_bytes);
        json_event_bytes = json_event_bytes
            .checked_add(bounded_serialized_len(
                &doc.value,
                remaining,
                "scoped projection JSON and event bytes",
            )?)
            .ok_or_else(|| {
                store_budget_error("scoped projection JSON and event byte count overflow")
            })?;
    }
    if let Some(closure) = &request.source_closure {
        for doc in closure.derived_documents() {
            enforce_logical_key_budget(
                capacity,
                &doc.namespace,
                &doc.key,
                "store_scoped_projection",
            )?;
            if !addresses.insert((doc.namespace.as_str(), doc.key.as_str())) {
                return Err(Error::config(
                    "store_scoped_projection",
                    "source closure overlaps replacement JSON",
                ));
            }
            let remaining = capacity.snapshot_max_bytes.saturating_sub(json_event_bytes);
            json_event_bytes = json_event_bytes
                .checked_add(bounded_serialized_len(
                    &doc.value,
                    remaining,
                    "scoped projection JSON and event bytes",
                )?)
                .ok_or_else(|| {
                    store_budget_error("scoped projection JSON and event byte count overflow")
                })?;
        }
    }
    let mut event_ids = BTreeSet::new();
    let derived_events = request
        .source_closure
        .as_ref()
        .map(|closure| closure.derived_events())
        .unwrap_or(&[]);
    for (index, event) in request.events.iter().chain(derived_events).enumerate() {
        enforce_event_key_budget(capacity, event, "store_scoped_projection")?;
        if !event_ids.insert(event.event_id.as_str()) {
            return Err(Error::config(
                "store_scoped_projection",
                "replacement payload contains duplicate event ids",
            ));
        }
        if index < request.events.len() && !event_matches_scoped_projection(event, &request.scope) {
            return Err(Error::config(
                "store_scoped_projection",
                "replacement payload contains an event outside the exact scope",
            ));
        }
        let remaining = capacity.snapshot_max_bytes.saturating_sub(json_event_bytes);
        json_event_bytes = json_event_bytes
            .checked_add(bounded_serialized_len(
                event,
                remaining,
                "scoped projection JSON and event bytes",
            )?)
            .ok_or_else(|| {
                store_budget_error("scoped projection JSON and event byte count overflow")
            })?;
    }
    if json_event_bytes > capacity.snapshot_max_bytes {
        return Err(store_budget_error(format!(
            "scoped projection JSON and event bytes {} exceed {}",
            json_event_bytes, capacity.snapshot_max_bytes
        )));
    }
    bounded_serialized_len(
        request,
        capacity.import_max_bytes,
        "scoped projection import bytes",
    )?;
    let final_blob_bytes = retained_blob_lengths
        .into_iter()
        .chain(replacement_blob_lengths)
        .try_fold(0_usize, |total, len| {
            total.checked_add(len).ok_or_else(|| {
                store_budget_error("scoped projection post-image blob byte count overflow")
            })
        })?;
    if final_kv_entries > capacity.kv_max_entries {
        return Err(store_budget_error(format!(
            "scoped projection post-image kv entries {} exceed {}",
            final_kv_entries, capacity.kv_max_entries
        )));
    }
    if final_blob_bytes > capacity.blob_max_bytes {
        return Err(store_budget_error(format!(
            "scoped projection post-image blob bytes {} exceed {}",
            final_blob_bytes, capacity.blob_max_bytes
        )));
    }
    if final_event_count > capacity.event_log_max_items {
        return Err(store_budget_error(format!(
            "scoped projection post-image event count {} exceeds {}",
            final_event_count, capacity.event_log_max_items
        )));
    }
    Ok(StoreBackendUsage {
        kv_entries: final_kv_entries,
        blob_bytes: final_blob_bytes,
        event_count: final_event_count,
    })
}

pub(super) fn reject_duplicate_known_keys(keys: &[(String, String)], kind: &str) -> Result<()> {
    let mut unique = BTreeSet::new();
    for (namespace, key) in keys {
        if !unique.insert((namespace, key)) {
            return Err(Error::config(
                "store_consistent_read",
                format!("duplicate {kind} address {namespace}/{key}"),
            ));
        }
    }
    Ok(())
}

pub(super) fn serialized_json_len(value: &Value) -> Result<usize> {
    serialized_len(value)
}

pub(crate) fn serialized_len(value: &impl serde::Serialize) -> Result<usize> {
    struct CountingWriter(usize);
    impl std::io::Write for CountingWriter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 = self.0.saturating_add(bytes.len());
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let mut writer = CountingWriter(0);
    serde_json::to_writer(&mut writer, value)
        .map_err(|error| Error::config("store_consistent_read", error.to_string()))?;
    Ok(writer.0)
}

pub(super) fn bounded_serialized_len(
    value: &impl serde::Serialize,
    max_bytes: usize,
    label: &'static str,
) -> Result<usize> {
    struct BoundedCountingWriter {
        bytes: usize,
        max_bytes: usize,
        exceeded: bool,
    }

    impl std::io::Write for BoundedCountingWriter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            let Some(next) = self.bytes.checked_add(bytes.len()) else {
                self.exceeded = true;
                return Err(std::io::Error::other("serialized byte count overflow"));
            };
            if next > self.max_bytes {
                self.exceeded = true;
                return Err(std::io::Error::other("serialized byte budget exceeded"));
            }
            self.bytes = next;
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let mut writer = BoundedCountingWriter {
        bytes: 0,
        max_bytes,
        exceeded: false,
    };
    if let Err(error) = serde_json::to_writer(&mut writer, value) {
        if writer.exceeded {
            return Err(store_budget_error(format!("{label} exceed {max_bytes}")));
        }
        return Err(Error::config("store_scoped_projection", error.to_string()));
    }
    Ok(writer.bytes)
}

pub(super) fn known_key_read_receipt(
    json: &[StoreBoundedKnownJsonRead],
    blobs: &[StoreBoundedKnownBlobRead],
    events: &[MemoryStoreEvent],
) -> Result<StoreReadReceipt> {
    let mut hasher = Sha256::new();
    hasher.update(b"beetle_memory_bounded_known_key_read_v1");
    hasher.update((json.len() as u64).to_be_bytes());
    for read in json {
        hasher.update(b"json");
        update_read_digest(&mut hasher, read.namespace.as_bytes());
        update_read_digest(&mut hasher, read.key.as_bytes());
        match &read.value {
            Some(value) => {
                hasher.update([1]);
                let value = bm_core::compact_runtime::json::to_vec(value)
                    .map_err(|error| Error::config("store_consistent_read", error.to_string()))?;
                update_read_digest(&mut hasher, &value);
            }
            None => hasher.update([0]),
        }
    }
    hasher.update((blobs.len() as u64).to_be_bytes());
    for read in blobs {
        hasher.update(b"blob");
        update_read_digest(&mut hasher, read.namespace.as_bytes());
        update_read_digest(&mut hasher, read.key.as_bytes());
        match &read.value {
            Some(value) => {
                hasher.update([1]);
                update_read_digest(&mut hasher, value);
            }
            None => hasher.update([0]),
        }
    }
    hasher.update((events.len() as u64).to_be_bytes());
    for event in events {
        hasher.update(b"event");
        let value = bm_core::compact_runtime::json::to_vec(event)
            .map_err(|error| Error::config("store_consistent_read", error.to_string()))?;
        update_read_digest(&mut hasher, &value);
    }
    Ok(StoreReadReceipt {
        state_digest: format!("{:x}", hasher.finalize()),
        json_doc_count: json.iter().filter(|read| read.value.is_some()).count(),
        blob_count: blobs.iter().filter(|read| read.value.is_some()).count(),
        event_count: events.len(),
        entry_count: json.len().checked_add(blobs.len()).ok_or_else(|| {
            Error::config("store_consistent_read", "read receipt entry count overflow")
        })?,
        json_bytes: json
            .iter()
            .filter_map(|read| read.value.as_ref())
            .try_fold(0usize, |total, value| {
                total
                    .checked_add(serialized_json_len(value)?)
                    .ok_or_else(|| {
                        Error::config(
                            "store_consistent_read",
                            "read receipt JSON byte count overflow",
                        )
                    })
            })?,
        blob_bytes: blobs
            .iter()
            .filter_map(|read| read.value.as_ref())
            .try_fold(0usize, |total, value| {
                total.checked_add(value.len()).ok_or_else(|| {
                    Error::config(
                        "store_consistent_read",
                        "read receipt blob byte count overflow",
                    )
                })
            })?,
    })
}

pub(super) fn immutable_read_session_receipt(
    json: &[StoreBoundedKnownJsonRead],
    blobs: &[StoreBoundedKnownBlobRead],
    json_bytes: usize,
    blob_bytes: usize,
) -> Result<StoreReadReceipt> {
    let mut receipt = known_key_read_receipt(json, blobs, &[])?;
    let mut hasher = Sha256::new();
    hasher.update(b"beetle_memory_immutable_read_session_v1");
    update_read_digest(&mut hasher, receipt.state_digest.as_bytes());
    receipt.state_digest = format!("{:x}", hasher.finalize());
    receipt.entry_count = json.len().checked_add(blobs.len()).ok_or_else(|| {
        Error::config(
            "store_immutable_read_session",
            "read receipt entry count overflow",
        )
    })?;
    receipt.json_bytes = json_bytes;
    receipt.blob_bytes = blob_bytes;
    Ok(receipt)
}

pub(super) fn update_read_digest(hasher: &mut Sha256, bytes: &[u8]) {
    hasher.update((bytes.len() as u64).to_be_bytes());
    hasher.update(bytes);
}

pub(super) fn validate_preconditions(
    capacity: StoreCapacityBudget,
    preconditions: &[StoreJsonPrecondition],
    json: &BTreeMap<(String, String), Value>,
) -> Result<()> {
    let mut addresses = BTreeSet::new();
    for precondition in preconditions {
        let (namespace, key, expected) = match precondition {
            StoreJsonPrecondition::PrefixCount {
                namespace,
                prefix,
                count,
            } => {
                enforce_logical_key_budget(
                    capacity,
                    namespace,
                    prefix,
                    "memory_write_transaction",
                )?;
                let actual = json
                    .range((namespace.clone(), prefix.clone())..)
                    .take_while(|((ns, key), _)| ns == namespace && key.starts_with(prefix))
                    .count();
                if actual != *count {
                    return Err(Error::conflict(
                        "memory_write_transaction_precondition_failed",
                        format!("JSON key count changed for {namespace}/{prefix}"),
                    ));
                }
                continue;
            }
            StoreJsonPrecondition::Absent { namespace, key } => (namespace, key, None),
            StoreJsonPrecondition::Exact {
                namespace,
                key,
                value,
            } => (namespace, key, Some(value)),
        };
        enforce_logical_key_budget(capacity, namespace, key, "memory_write_transaction")?;
        if !addresses.insert((namespace.as_str(), key.as_str())) {
            return Err(Error::config(
                "memory_write_transaction_preflight_failed",
                format!("duplicate precondition for {namespace}/{key}"),
            ));
        }
        let observed = json.get(&(namespace.clone(), key.clone()));
        if observed != expected {
            return Err(Error::conflict(
                "memory_write_transaction_precondition_failed",
                format!("json precondition failed for {namespace}/{key}"),
            ));
        }
    }
    Ok(())
}

pub(super) fn validate_blob_preconditions(
    capacity: StoreCapacityBudget,
    preconditions: &[StoreBlobPrecondition],
    blobs: &BTreeMap<(String, String), Vec<u8>>,
) -> Result<()> {
    let mut addresses = BTreeSet::new();
    for precondition in preconditions {
        let (namespace, key, expected_digest) = match precondition {
            StoreBlobPrecondition::Absent { namespace, key } => (namespace, key, None),
            StoreBlobPrecondition::ExactDigest {
                namespace,
                key,
                content_digest,
            } => {
                let canonical = content_digest.strip_prefix("sha256:").is_some_and(|hex| {
                    hex.len() == 64
                        && hex
                            .bytes()
                            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
                });
                if !canonical {
                    return Err(Error::config(
                        "memory_write_transaction_preflight_failed",
                        format!("non-canonical blob digest for {namespace}/{key}"),
                    ));
                }
                (namespace, key, Some(content_digest))
            }
        };
        enforce_logical_key_budget(capacity, namespace, key, "memory_write_transaction")?;
        if !addresses.insert((namespace.as_str(), key.as_str())) {
            return Err(Error::config(
                "memory_write_transaction_preflight_failed",
                format!("duplicate blob precondition for {namespace}/{key}"),
            ));
        }
        let observed = blobs
            .get(&(namespace.clone(), key.clone()))
            .map(|value| format!("sha256:{:x}", Sha256::digest(value)));
        if observed.as_ref() != expected_digest {
            return Err(Error::conflict(
                "memory_write_transaction_precondition_failed",
                format!("blob precondition failed for {namespace}/{key}"),
            ));
        }
    }
    Ok(())
}

pub(super) fn reject_duplicate_mutation(
    addresses: &mut BTreeSet<(String, String)>,
    namespace: &str,
    key: &str,
) -> Result<()> {
    if addresses.insert((namespace.to_string(), key.to_string())) {
        Ok(())
    } else {
        Err(Error::config(
            "memory_write_transaction_preflight_failed",
            format!("duplicate mutation for {namespace}/{key}"),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn v12_precondition_index_preserves_duplicate_key_precedence() {
        let v1 = json!({"rev": 1});
        let v2 = json!({"rev": 2});

        // [Absent, Exact]: first_any sees Absent, has_absent is true, first_exact sees Exact(v1).
        let absent_then_exact = vec![
            StoreJsonPrecondition::Absent {
                namespace: "ns".to_string(),
                key: "k1".to_string(),
            },
            StoreJsonPrecondition::Exact {
                namespace: "ns".to_string(),
                key: "k1".to_string(),
                value: v1.clone(),
            },
        ];
        let idx = PreconditionIndex::new(&absent_then_exact);
        assert!(matches!(
            idx.get_any("ns", "k1"),
            Some(StoreJsonPrecondition::Absent { .. })
        ));
        assert!(idx.has_absent("ns", "k1"));
        assert_eq!(idx.get_exact("ns", "k1"), Some(&v1));
        assert!(idx.has_exact_value("ns", "k1", &v1));
        assert!(!idx.has_exact_value("ns", "k1", &v2));

        // [Exact(v1), Absent, Exact(v2)]: first_any & first_exact both pin v1, has_absent is true.
        let exact_then_absent = vec![
            StoreJsonPrecondition::Exact {
                namespace: "ns".to_string(),
                key: "k1".to_string(),
                value: v1.clone(),
            },
            StoreJsonPrecondition::Absent {
                namespace: "ns".to_string(),
                key: "k1".to_string(),
            },
            StoreJsonPrecondition::Exact {
                namespace: "ns".to_string(),
                key: "k1".to_string(),
                value: v2.clone(),
            },
        ];
        let idx2 = PreconditionIndex::new(&exact_then_absent);
        assert!(matches!(
            idx2.get_any("ns", "k1"),
            Some(StoreJsonPrecondition::Exact { value, .. }) if value == &v1
        ));
        assert!(idx2.has_absent("ns", "k1"));
        assert_eq!(idx2.get_exact("ns", "k1"), Some(&v1));
        assert!(idx2.has_exact_value("ns", "k1", &v1));
        assert!(!idx2.has_exact_value("ns", "k1", &v2));
    }
}
