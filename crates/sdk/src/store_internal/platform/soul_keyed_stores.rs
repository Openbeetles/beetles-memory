#![allow(unused_imports)]
use super::*;

pub(super) fn validate_runtime_skill_owner_post_image(
    batch: &StoreMutationBatch,
    before: &BackendTransactionState,
    after: &BackendTransactionState,
    governed_runtime_skill_owner_limit: Option<usize>,
) -> Result<()> {
    let owner_namespace = crate::store_internal::schema::RUNTIME_SKILL_RECORD_NAMESPACE;
    let manifest_namespace = crate::store_internal::schema::RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE;
    if !batch_mutates_namespace(batch, owner_namespace)
        && !batch_mutates_namespace(batch, manifest_namespace)
    {
        return Ok(());
    }
    let max_owners = governed_runtime_skill_owner_limit
        .filter(|limit| *limit > 0)
        .ok_or_else(|| {
            Error::config(
                "memory_write_transaction_runtime_skill_post_image_invalid",
                "typed runtime skill mutations require a positive request-pinned owner limit",
            )
        })?;

    let mutated_addresses = batch
        .mutations
        .iter()
        .filter_map(|mutation| match mutation {
            StoreMutation::PutJson { namespace, key, .. }
            | StoreMutation::DeleteJson { namespace, key, .. }
                if namespace == owner_namespace || namespace == manifest_namespace =>
            {
                Some((namespace.as_str(), key.as_str()))
            }
            _ => None,
        })
        .collect_btree_set();
    let mut scopes = BTreeSet::<(String, RuntimeSkillOwningScope)>::new();
    for state in [before, after] {
        for ((namespace, key), value) in &state.json {
            if !mutated_addresses.contains(&(namespace.as_str(), key.as_str())) {
                continue;
            }
            if namespace == owner_namespace {
                if let Ok(record) =
                    bm_core::compact_runtime::json::from_value_ref::<RuntimeSkillOwnerRecord>(value)
                {
                    scopes.insert((record.memory_space_id, record.owning_scope));
                }
            } else if namespace == manifest_namespace {
                if let Ok(manifest) = bm_core::compact_runtime::json::from_value_ref::<
                    RuntimeSkillScopeManifest,
                >(value)
                {
                    scopes.insert((manifest.memory_space_id, manifest.owning_scope));
                }
            }
        }
    }
    if scopes.is_empty() {
        return Err(Error::config(
            "memory_write_transaction_runtime_skill_post_image_invalid",
            "runtime skill mutation has no decodable physical owning scope",
        ));
    }

    for (memory_space_id, owning_scope) in scopes {
        let batch_owning_scope = match &batch.scope.physical_owning_scope {
            crate::store_internal::StorePhysicalOwningScope::Subject { mounted_subject_id } => {
                RuntimeSkillOwningScope::Subject {
                    mounted_subject_id: mounted_subject_id.clone(),
                }
            }
            crate::store_internal::StorePhysicalOwningScope::SharedProgram => {
                RuntimeSkillOwningScope::SharedProgram
            }
        };
        if memory_space_id != batch.scope.memory_space_id || owning_scope != batch_owning_scope {
            return Err(Error::config(
                "memory_write_transaction_runtime_skill_post_image_invalid",
                "runtime skill owner scope differs from the transaction physical authority",
            ));
        }
        validate_runtime_skill_scope_image(
            after,
            &memory_space_id,
            &owning_scope,
            max_owners,
            "memory_write_transaction_runtime_skill_post_image_invalid",
        )?;
    }
    Ok(())
}

pub(super) fn validate_runtime_skill_scope_image(
    state: &BackendTransactionState,
    memory_space_id: &str,
    owning_scope: &RuntimeSkillOwningScope,
    max_owners: usize,
    stage: &'static str,
) -> Result<()> {
    let owner_namespace = crate::store_internal::schema::RUNTIME_SKILL_RECORD_NAMESPACE;
    let manifest_namespace = crate::store_internal::schema::RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE;
    let records = state
        .json
        .iter()
        .filter(|((namespace, _), _)| namespace == owner_namespace)
        .map(|(_, value)| {
            bm_core::compact_runtime::json::from_value_ref::<RuntimeSkillOwnerRecord>(value)
                .map_err(|error| {
                    Error::config(stage, format!("runtime skill owner decode failed: {error}"))
                })
        })
        .collect::<Result<Vec<_>>>()?
        .into_iter()
        .filter(|record| {
            record.memory_space_id == memory_space_id && record.owning_scope == *owning_scope
        })
        .collect::<Vec<_>>();
    let bindings = records
        .iter()
        .map(RuntimeSkillOwnerBinding::from_record)
        .collect::<Result<Vec<_>>>()?;
    let manifest_key = runtime_skill_scope_manifest_key(memory_space_id, owning_scope)?;
    let manifest_value = state
        .json
        .get(&(manifest_namespace.to_string(), manifest_key));
    if bindings.is_empty() {
        if manifest_value.is_some() {
            return Err(Error::config(
                stage,
                "empty runtime skill scope must not retain a manifest",
            ));
        }
        return Ok(());
    }
    let manifest_value = manifest_value.ok_or_else(|| {
        Error::config(
            stage,
            "runtime skill owners require their exact scope manifest",
        )
    })?;
    let manifest =
        bm_core::compact_runtime::json::from_value_ref::<RuntimeSkillScopeManifest>(manifest_value)
            .map_err(|error| {
                Error::config(
                    stage,
                    format!("runtime skill scope manifest decode failed: {error}"),
                )
            })?;
    manifest
        .validate_exact(memory_space_id, owning_scope, bindings, max_owners)
        .map_err(|error| Error::config(stage, error.to_string()))
}

pub(crate) fn validate_runtime_skill_store_image(
    state: &BackendTransactionState,
    max_owners: usize,
    stage: &'static str,
) -> Result<()> {
    if max_owners == 0 {
        return Err(Error::config(
            stage,
            "runtime skill footprint validation requires a positive pinned owner limit",
        ));
    }
    let owner_namespace = crate::store_internal::schema::RUNTIME_SKILL_RECORD_NAMESPACE;
    let manifest_namespace = crate::store_internal::schema::RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE;
    let mut scopes = BTreeSet::new();
    for ((namespace, _), value) in &state.json {
        if namespace == owner_namespace {
            let record =
                bm_core::compact_runtime::json::from_value_ref::<RuntimeSkillOwnerRecord>(value)
                    .map_err(|error| Error::config(stage, error.to_string()))?;
            scopes.insert((record.memory_space_id, record.owning_scope));
        } else if namespace == manifest_namespace {
            let manifest =
                bm_core::compact_runtime::json::from_value_ref::<RuntimeSkillScopeManifest>(value)
                    .map_err(|error| Error::config(stage, error.to_string()))?;
            scopes.insert((manifest.memory_space_id, manifest.owning_scope));
        }
    }
    for (memory_space_id, owning_scope) in scopes {
        validate_runtime_skill_scope_image(
            state,
            &memory_space_id,
            &owning_scope,
            max_owners,
            stage,
        )?;
    }
    Ok(())
}

pub(super) fn governed_transaction_dependency_json_reads(
    batch: &StoreMutationBatch,
    preconditions: &[StoreJsonPrecondition],
) -> Result<BTreeSet<(String, String)>> {
    let mut documents = Vec::new();
    for mutation in &batch.mutations {
        if let StoreMutation::PutJson {
            namespace,
            key,
            value,
            ..
        } = mutation
        {
            documents.push((namespace.as_str(), key.as_str(), value));
        }
    }
    for precondition in preconditions {
        if let StoreJsonPrecondition::Exact {
            namespace,
            key,
            value,
        } = precondition
        {
            documents.push((namespace.as_str(), key.as_str(), value));
        }
    }

    let mut reads = BTreeSet::new();
    for (namespace, _key, value) in documents {
        // Soul/source/relationship dependencies are resolved from both old
        // and proposed values under each backend's transaction fence.
        match namespace {
            CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE => {
                if batch_mutates_namespace(batch, LONG_TERM_GOVERNANCE_POLICY_NAMESPACE) {
                    let manifest = decode_transaction_dependency::<ControlPlaneScopeManifest>(
                        value,
                        "control plane scope manifest",
                    )?;
                    reads.extend(
                        manifest
                            .entries
                            .into_iter()
                            .filter(|entry| {
                                entry.namespace == LONG_TERM_GOVERNANCE_POLICY_NAMESPACE
                            })
                            .map(|entry| (entry.namespace, entry.key)),
                    );
                }
            }

            namespace
                if graph_facet_post_image::append_thick_transaction_dependency_reads(
                    batch, namespace, value, &mut reads,
                )? => {}
            LONG_TERM_CONTROL_REVISION_NAMESPACE => {
                let revision = decode_transaction_dependency::<LongTermMemoryControlRevision>(
                    value,
                    "long-term control revision",
                )?;
                reads.extend(governed_owner_storage_addresses(
                    &batch.scope.memory_space_id,
                    &batch.scope.subject_id,
                    &revision.transition.predecessor.owner_ref,
                    revision.transition.predecessor.owner_revision,
                )?);
                if let Some(successor) = revision.transition.successor {
                    reads.extend(governed_owner_storage_addresses(
                        &batch.scope.memory_space_id,
                        &batch.scope.subject_id,
                        &successor.owner_ref,
                        successor.owner_revision,
                    )?);
                }
            }
            LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE => {
                let tombstone = decode_transaction_dependency::<LongTermMemoryTombstone>(
                    value,
                    "long-term control tombstone",
                )?;
                reads.extend(governed_owner_storage_addresses(
                    &batch.scope.memory_space_id,
                    &batch.scope.subject_id,
                    &GovernedMemoryOwnerRef::new(
                        GovernedMemoryOwnerPlane::LongTerm,
                        tombstone.record_id,
                    ),
                    tombstone.last_owner_revision,
                )?);
            }
            _ => {}
        }
    }
    Ok(reads)
}

pub(super) fn governed_owner_storage_addresses(
    memory_space_id: &str,
    _mounted_subject_id: &str,
    owner_ref: &GovernedMemoryOwnerRef,
    owner_revision: u64,
) -> Result<Vec<(String, String)>> {
    match owner_ref.owner_plane {
        GovernedMemoryOwnerPlane::LongTerm => Ok(vec![
            (
                crate::store_internal::schema::LONG_TERM_HEAD_MANIFEST_NAMESPACE.to_string(),
                long_term_version_head_key(memory_space_id, memory_space_id, owner_ref)?,
            ),
            (
                crate::store_internal::schema::LONG_TERM_VERSION_MATERIAL_NAMESPACE.to_string(),
                long_term_version_material_key(
                    memory_space_id,
                    memory_space_id,
                    owner_ref,
                    owner_revision,
                )?,
            ),
        ]),
        GovernedMemoryOwnerPlane::EvidenceDocument => Ok(vec![(
            GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.to_string(),
            scoped_governed_evidence_document_key(memory_space_id, &owner_ref.owner_id)?,
        )]),
        _ => Err(Error::config(
            "memory_write_transaction_dependency_read_set",
            format!(
                "unsupported governed owner plane {}",
                owner_ref.owner_plane.as_str()
            ),
        )),
    }
}

pub(super) fn decode_transaction_dependency<T: DeserializeOwned>(
    value: &serde_json::Value,
    label: &str,
) -> Result<T> {
    bm_core::compact_runtime::json::from_value_ref(value).map_err(|error| {
        Error::config(
            "memory_write_transaction_dependency_read_set",
            format!("invalid {label}: {error}"),
        )
    })
}

#[cfg_attr(feature = "target-esp", allow(dead_code))]
pub(super) fn decode_optional_governed_doc<T: DeserializeOwned>(
    value: Option<&serde_json::Value>,
    stage: &'static str,
) -> Result<Option<T>> {
    value
        .map(bm_core::compact_runtime::json::from_value_ref)
        .transpose()
        .map_err(|error| Error::config(stage, error.to_string()))
}

pub(super) fn governed_image<T: DeserializeOwned>(
    namespace: &str,
    key: &str,
    before: &BackendTransactionState,
    after: &BackendTransactionState,
) -> Result<GovernedDocumentImage<T>> {
    let decode = |value: Option<&serde_json::Value>| {
        value
            .map(bm_core::compact_runtime::json::from_value_ref)
            .transpose()
            .map_err(|error| {
                Error::config(
                    "memory_write_transaction_post_image_decode_failed",
                    format!("{namespace}/{key}: {error}"),
                )
            })
    };
    Ok(GovernedDocumentImage {
        physical_key: key.to_string(),
        before: decode(before.json.get(&(namespace.to_string(), key.to_string())))?,
        after: decode(after.json.get(&(namespace.to_string(), key.to_string())))?,
    })
}

pub(super) fn governed_image_in_tx<T: DeserializeOwned + Clone + 'static>(
    namespace: &str,
    key: &str,
    before: &BackendTransactionState,
    after: &BackendTransactionState,
    tx_image: Option<&crate::store_internal::transaction::DecodedTxImage<'_>>,
) -> Result<GovernedDocumentImage<T>> {
    let Some(tx) = tx_image else {
        return governed_image(namespace, key, before, after);
    };
    let map_err = |error: serde_json::Error| {
        Error::config(
            "memory_write_transaction_post_image_decode_failed",
            format!("{namespace}/{key}: {error}"),
        )
    };
    let before_doc = tx
        .before_doc::<T>(namespace, key, map_err)?
        .map(|rc| (*rc).clone());
    let after_doc = tx
        .after_doc::<T>(namespace, key, map_err)?
        .map(|rc| (*rc).clone());
    Ok(GovernedDocumentImage {
        physical_key: key.to_string(),
        before: before_doc,
        after: after_doc,
    })
}

pub(super) fn long_term_current_material_in_state(
    state: &BackendTransactionState,
    memory_space_id: &str,
    factual_owner_id: &str,
    owner_ref: &GovernedMemoryOwnerRef,
) -> Result<Option<(String, LongTermMemoryVersionMaterial)>> {
    let head_key = long_term_version_head_key(memory_space_id, factual_owner_id, owner_ref)?;
    let Some(head_value) = state.json.get(&(
        crate::store_internal::schema::LONG_TERM_HEAD_MANIFEST_NAMESPACE.to_string(),
        head_key.clone(),
    )) else {
        return Ok(None);
    };
    let head =
        bm_core::compact_runtime::json::from_value_ref::<LongTermMemoryHeadManifest>(head_value)
            .map_err(|error| {
                Error::config(
                    "memory_write_transaction_typed_owner_resolver_failed",
                    format!("invalid long-term head {head_key}: {error}"),
                )
            })?;
    if !head.validate_contract().accepted
        || head.memory_space_id != memory_space_id
        || head.factual_owner_id != factual_owner_id
        || head.owner_ref != *owner_ref
    {
        return Err(Error::config(
            "memory_write_transaction_typed_owner_resolver_failed",
            format!("long-term head {head_key} has invalid scope or owner binding"),
        ));
    }
    if head.terminal_transition_ref.is_some() {
        return Ok(None);
    }
    let retained = head
        .retained_revision_digests
        .iter()
        .find(|retained| retained.owner_revision == head.current_revision)
        .ok_or_else(|| {
            Error::config(
                "memory_write_transaction_typed_owner_resolver_failed",
                format!("long-term head {head_key} has no current retained material"),
            )
        })?;
    let material_key = long_term_version_material_key(
        memory_space_id,
        factual_owner_id,
        owner_ref,
        head.current_revision,
    )?;
    let material_value = state
        .json
        .get(&(
            crate::store_internal::schema::LONG_TERM_VERSION_MATERIAL_NAMESPACE.to_string(),
            material_key.clone(),
        ))
        .ok_or_else(|| {
            Error::config(
                "memory_write_transaction_typed_owner_resolver_failed",
                format!("long-term current material {material_key} is missing"),
            )
        })?;
    let material = bm_core::compact_runtime::json::from_value_ref::<LongTermMemoryVersionMaterial>(
        material_value,
    )
    .map_err(|error| {
        Error::config(
            "memory_write_transaction_typed_owner_resolver_failed",
            format!("invalid long-term material {material_key}: {error}"),
        )
    })?;
    if !material.validate_contract().accepted
        || material.memory_space_id != memory_space_id
        || material.factual_owner_id != factual_owner_id
        || material.owner_ref != *owner_ref
        || material.owner_revision != head.current_revision
        || material.content_digest != retained.content_digest
    {
        return Err(Error::config(
            "memory_write_transaction_typed_owner_resolver_failed",
            format!("long-term material {material_key} differs from its exact head binding"),
        ));
    }
    Ok(Some((material_key, material)))
}

fn long_term_current_material_in_tx(
    tx: &crate::store_internal::transaction::DecodedTxImage<'_>,
    is_after: bool,
    memory_space_id: &str,
    factual_owner_id: &str,
    owner_ref: &GovernedMemoryOwnerRef,
) -> Result<Option<(String, LongTermMemoryVersionMaterial)>> {
    let head_key = long_term_version_head_key(memory_space_id, factual_owner_id, owner_ref)?;
    let head_ns = crate::store_internal::schema::LONG_TERM_HEAD_MANIFEST_NAMESPACE;
    let map_head_err = |error: serde_json::Error| {
        Error::config(
            "memory_write_transaction_typed_owner_resolver_failed",
            format!("invalid long-term head {head_key}: {error}"),
        )
    };
    let head = if is_after {
        tx.after_doc::<LongTermMemoryHeadManifest>(head_ns, &head_key, map_head_err)?
    } else {
        tx.before_doc::<LongTermMemoryHeadManifest>(head_ns, &head_key, map_head_err)?
    };
    let Some(head) = head else {
        return Ok(None);
    };
    if !head.validate_contract().accepted
        || head.memory_space_id != memory_space_id
        || head.factual_owner_id != factual_owner_id
        || head.owner_ref != *owner_ref
    {
        return Err(Error::config(
            "memory_write_transaction_typed_owner_resolver_failed",
            format!("long-term head {head_key} has invalid scope or owner binding"),
        ));
    }
    if head.terminal_transition_ref.is_some() {
        return Ok(None);
    }
    let retained = head
        .retained_revision_digests
        .iter()
        .find(|retained| retained.owner_revision == head.current_revision)
        .ok_or_else(|| {
            Error::config(
                "memory_write_transaction_typed_owner_resolver_failed",
                format!("long-term head {head_key} has no current retained material"),
            )
        })?;
    let material_key = long_term_version_material_key(
        memory_space_id,
        factual_owner_id,
        owner_ref,
        head.current_revision,
    )?;
    let material_ns = crate::store_internal::schema::LONG_TERM_VERSION_MATERIAL_NAMESPACE;
    let map_mat_err = |error: serde_json::Error| {
        Error::config(
            "memory_write_transaction_typed_owner_resolver_failed",
            format!("invalid long-term material {material_key}: {error}"),
        )
    };
    let material = if is_after {
        tx.after_doc::<LongTermMemoryVersionMaterial>(material_ns, &material_key, map_mat_err)?
    } else {
        tx.before_doc::<LongTermMemoryVersionMaterial>(material_ns, &material_key, map_mat_err)?
    }
    .ok_or_else(|| {
        Error::config(
            "memory_write_transaction_typed_owner_resolver_failed",
            format!("long-term current material {material_key} is missing"),
        )
    })?;
    if !material.validate_contract().accepted
        || material.memory_space_id != memory_space_id
        || material.factual_owner_id != factual_owner_id
        || material.owner_ref != *owner_ref
        || material.owner_revision != head.current_revision
        || material.content_digest != retained.content_digest
    {
        return Err(Error::config(
            "memory_write_transaction_typed_owner_resolver_failed",
            format!("long-term material {material_key} differs from its exact head binding"),
        ));
    }
    Ok(Some((material_key, (*material).clone())))
}

pub(super) fn governed_long_term_material_image_in_tx(
    memory_space_id: &str,
    factual_owner_id: &str,
    owner_ref: &GovernedMemoryOwnerRef,
    before: &BackendTransactionState,
    after: &BackendTransactionState,
    tx_image: Option<&crate::store_internal::transaction::DecodedTxImage<'_>>,
) -> Result<LongTermMemoryVersionMaterialImage> {
    let (before_material, after_material) = match tx_image {
        Some(tx) => (
            long_term_current_material_in_tx(
                tx,
                false,
                memory_space_id,
                factual_owner_id,
                owner_ref,
            )?,
            long_term_current_material_in_tx(
                tx,
                true,
                memory_space_id,
                factual_owner_id,
                owner_ref,
            )?,
        ),
        None => (
            long_term_current_material_in_state(
                before,
                memory_space_id,
                factual_owner_id,
                owner_ref,
            )?,
            long_term_current_material_in_state(
                after,
                memory_space_id,
                factual_owner_id,
                owner_ref,
            )?,
        ),
    };
    Ok(LongTermMemoryVersionMaterialImage {
        before_physical_key: before_material.as_ref().map(|(key, _)| key.clone()),
        before: before_material.map(|(_, material)| material),
        after_physical_key: after_material.as_ref().map(|(key, _)| key.clone()),
        after: after_material.map(|(_, material)| material),
    })
}

pub(super) fn ensure_post_image_validation(
    stage: &'static str,
    validation: GovernedPostImageValidation,
) -> Result<()> {
    if validation.accepted {
        return Ok(());
    }
    Err(Error::config(stage, validation.failures.join(",")))
}

pub(super) fn batch_mutates_namespace(batch: &StoreMutationBatch, namespace: &str) -> bool {
    batch.mutations.iter().any(|mutation| match mutation {
        StoreMutation::PutJson {
            namespace: mutated, ..
        }
        | StoreMutation::DeleteJson {
            namespace: mutated, ..
        } => mutated == namespace,
        _ => false,
    })
}

pub(in super::super) fn batch_json_keys(
    batch: &StoreMutationBatch,
    namespace: &str,
) -> BTreeSet<String> {
    batch
        .mutations
        .iter()
        .filter_map(|mutation| match mutation {
            StoreMutation::PutJson {
                namespace: mutated,
                key,
                ..
            }
            | StoreMutation::DeleteJson {
                namespace: mutated,
                key,
                ..
            } if mutated == namespace => Some(key.clone()),
            _ => None,
        })
        .collect_btree_set()
}

pub(crate) fn governance_policy_identity(value: &serde_json::Value) -> Result<String> {
    let policy: MemoryLongTermGovernancePolicy =
        bm_core::compact_runtime::json::from_value_ref(value)
            .map_err(|error| Error::config("long_term_policy_closure", error.to_string()))?;
    bm_core::compact_runtime::json::to_string(&(
        &policy.memory_space_id,
        &policy.kind,
        &policy.selector,
        &policy.duration,
        &policy.expires_at,
    ))
    .map_err(|error| Error::config("long_term_policy_closure", error.to_string()))
}

pub(crate) fn validate_unique_governance_policies(
    json: &BTreeMap<(String, String), serde_json::Value>,
) -> Result<()> {
    let mut identities = BTreeSet::new();
    for ((namespace, _), value) in json {
        if namespace != LONG_TERM_GOVERNANCE_POLICY_NAMESPACE {
            continue;
        }
        let identity = governance_policy_identity(value)?;
        if !identities.insert(identity) {
            return Err(Error::conflict(
                "long_term_policy_duplicate",
                "policy logical identity is already present",
            ));
        }
    }
    Ok(())
}

pub(super) fn validate_control_post_image(
    batch: &StoreMutationBatch,
    before: &BackendTransactionState,
    after: &BackendTransactionState,
    tx_image: Option<&crate::store_internal::transaction::DecodedTxImage<'_>>,
) -> Result<()> {
    let control_namespaces = [
        LONG_TERM_CONTROL_REVISION_NAMESPACE,
        LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
        LONG_TERM_GOVERNANCE_POLICY_NAMESPACE,
        LONG_TERM_CONTROL_AUDIT_NAMESPACE,
    ];
    if !control_namespaces
        .iter()
        .any(|namespace| batch_mutates_namespace(batch, namespace))
    {
        return Ok(());
    }
    if batch_mutates_namespace(batch, LONG_TERM_GOVERNANCE_POLICY_NAMESPACE) {
        validate_unique_governance_policies(&after.json)?;
    }
    let memory_space_id = batch.scope.memory_space_id.as_str();
    let revisions = batch_json_keys(batch, LONG_TERM_CONTROL_REVISION_NAMESPACE)
        .into_iter()
        .map(|key| {
            governed_image_in_tx::<LongTermMemoryControlRevision>(
                LONG_TERM_CONTROL_REVISION_NAMESPACE,
                &key,
                before,
                after,
                tx_image,
            )
        })
        .collect::<Result<Vec<_>>>()?;
    let tombstones = batch_json_keys(batch, LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE)
        .into_iter()
        .map(|key| {
            governed_image_in_tx::<LongTermMemoryTombstone>(
                LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
                &key,
                before,
                after,
                tx_image,
            )
        })
        .collect::<Result<Vec<_>>>()?;
    let policies = batch_json_keys(batch, LONG_TERM_GOVERNANCE_POLICY_NAMESPACE)
        .into_iter()
        .map(|key| {
            governed_image_in_tx::<MemoryLongTermGovernancePolicy>(
                LONG_TERM_GOVERNANCE_POLICY_NAMESPACE,
                &key,
                before,
                after,
                tx_image,
            )
        })
        .collect::<Result<Vec<_>>>()?;
    let audits = batch_json_keys(batch, LONG_TERM_CONTROL_AUDIT_NAMESPACE)
        .into_iter()
        .map(|key| {
            governed_image_in_tx::<LongTermMemoryControlAuditEvent>(
                LONG_TERM_CONTROL_AUDIT_NAMESPACE,
                &key,
                before,
                after,
                tx_image,
            )
        })
        .collect::<Result<Vec<_>>>()?;
    let actor_subject_id = audits
        .iter()
        .find_map(|image| image.after.as_ref())
        .map(|audit| audit.actor_subject_id.clone())
        .ok_or_else(|| {
            Error::config(
                "memory_write_transaction_control_post_image_invalid",
                "control transaction has no typed audit operation",
            )
        })?;
    let mut owner_ids = BTreeSet::new();
    for image in &revisions {
        if let Some(value) = image.after.as_ref().or(image.before.as_ref()) {
            owner_ids.insert(value.transition.predecessor.owner_ref.owner_id.clone());
            if let Some(successor) = value.transition.successor.as_ref() {
                owner_ids.insert(successor.owner_ref.owner_id.clone());
            }
        }
    }
    for image in &tombstones {
        if let Some(value) = image.after.as_ref().or(image.before.as_ref()) {
            owner_ids.insert(value.record_id.clone());
        }
    }
    let owner_records = owner_ids
        .into_iter()
        .map(|owner_id| {
            governed_long_term_material_image_in_tx(
                memory_space_id,
                memory_space_id,
                &GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, owner_id),
                before,
                after,
                tx_image,
            )
        })
        .collect::<Result<Vec<_>>>()?;
    ensure_post_image_validation(
        "memory_write_transaction_control_post_image_invalid",
        validate_long_term_control_post_image(&LongTermControlPostImageClosure {
            transaction_id: batch.transaction_id.clone(),
            expected_operation: None,
            memory_space_id: memory_space_id.to_string(),
            factual_owner_id: memory_space_id.to_string(),
            actor_subject_id,
            owner_records,
            revisions,
            tombstones,
            policies,
            audits,
        }),
    )
}

pub(crate) fn validate_control_document_for_scope(
    namespace: &str,
    physical_key: &str,
    value: &serde_json::Value,
    memory_space_id: &str,
    factual_owner_id: &str,
) -> Result<()> {
    let logical_key = match namespace {
        LONG_TERM_CONTROL_REVISION_NAMESPACE => {
            let revision = bm_core::compact_runtime::json::from_value_ref::<
                LongTermMemoryControlRevision,
            >(value)
            .map_err(|error| {
                Error::config(
                    "control_plane_scope_manifest",
                    format!("control revision decode failed: {error}"),
                )
            })?;
            if revision.memory_space_id != memory_space_id
                || revision.factual_owner_id != factual_owner_id
            {
                return Err(Error::config(
                    "control_plane_scope_manifest",
                    "control revision owner scope differs from the manifest scope",
                ));
            }
            revision.revision_id
        }
        LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE => {
            let tombstone =
                bm_core::compact_runtime::json::from_value_ref::<LongTermMemoryTombstone>(value)
                    .map_err(|error| {
                        Error::config(
                            "control_plane_scope_manifest",
                            format!("control tombstone decode failed: {error}"),
                        )
                    })?;
            tombstone.validate_contract().map_err(|error| {
                Error::config(
                    "control_plane_scope_manifest",
                    format!("control tombstone contract failed: {error}"),
                )
            })?;
            if tombstone.memory_space_id != memory_space_id
                || tombstone.factual_owner_id != factual_owner_id
            {
                return Err(Error::config(
                    "control_plane_scope_manifest",
                    "control tombstone owner scope differs from the manifest scope",
                ));
            }
            tombstone.record_id
        }
        LONG_TERM_GOVERNANCE_POLICY_NAMESPACE => {
            let policy = bm_core::compact_runtime::json::from_value_ref::<
                MemoryLongTermGovernancePolicy,
            >(value)
            .map_err(|error| {
                Error::config(
                    "control_plane_scope_manifest",
                    format!("governance policy decode failed: {error}"),
                )
            })?;
            if policy.memory_space_id != memory_space_id
                || policy.selector.memory_space_id.as_deref() != Some(memory_space_id)
            {
                return Err(Error::config(
                    "control_plane_scope_manifest",
                    "governance policy must declare the exact memory-space closure",
                ));
            }
            policy.policy_id
        }
        LONG_TERM_CONTROL_AUDIT_NAMESPACE => {
            let audit = bm_core::compact_runtime::json::from_value_ref::<
                LongTermMemoryControlAuditEvent,
            >(value)
            .map_err(|error| {
                Error::config(
                    "control_plane_scope_manifest",
                    format!("control audit decode failed: {error}"),
                )
            })?;
            if audit.memory_space_id.as_deref() != Some(memory_space_id)
                || audit.factual_owner_id != factual_owner_id
                || audit.effects.iter().any(|effect| match effect {
                    ControlEffectRef::Revision {
                        factual_owner_id: effect_owner_id,
                        ..
                    }
                    | ControlEffectRef::Tombstone {
                        factual_owner_id: effect_owner_id,
                        ..
                    }
                    | ControlEffectRef::Policy {
                        factual_owner_id: effect_owner_id,
                        ..
                    } => effect_owner_id != factual_owner_id,
                })
            {
                return Err(Error::config(
                    "control_plane_scope_manifest",
                    "control audit owner closure differs from the manifest scope",
                ));
            }
            audit.event_id
        }
        _ => {
            return Err(Error::config(
                "control_plane_scope_manifest",
                format!("unsupported control-plane namespace {namespace}"),
            ));
        }
    };
    let expected = scoped_long_term_control_storage_key(memory_space_id, namespace, &logical_key)?;
    if expected != physical_key {
        return Err(Error::config(
            "control_plane_scope_manifest",
            "control-plane document physical key is not canonical",
        ));
    }
    Ok(())
}

pub(super) fn validate_control_audit_closure(
    batch: &StoreMutationBatch,
    preconditions: &[StoreJsonPrecondition],
) -> Result<()> {
    let control_mutated = batch.mutations.iter().any(|mutation| match mutation {
        StoreMutation::PutJson { namespace, .. } | StoreMutation::DeleteJson { namespace, .. } => {
            matches!(
                namespace.as_str(),
                LONG_TERM_CONTROL_REVISION_NAMESPACE
                    | LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE
                    | LONG_TERM_GOVERNANCE_POLICY_NAMESPACE
            )
        }
        _ => false,
    });
    let audit_mutated = batch.mutations.iter().any(|mutation| match mutation {
        StoreMutation::PutJson { namespace, .. } | StoreMutation::DeleteJson { namespace, .. } => {
            namespace == LONG_TERM_CONTROL_AUDIT_NAMESPACE
        }
        _ => false,
    });
    if control_mutated != audit_mutated {
        return Err(Error::config(
            "memory_write_transaction_control_audit_closure_missing",
            "control metadata and its audit event must mutate in the same transaction",
        ));
    }
    if !control_mutated {
        return Ok(());
    }

    let mut required_record_ids = BTreeSet::new();
    let mut required_policy_ids = BTreeSet::new();
    let mut audited_record_ids = BTreeSet::new();
    let mut audited_policy_ids = BTreeSet::new();

    for mutation in &batch.mutations {
        let (namespace, key, record_key) = match mutation {
            StoreMutation::PutJson {
                namespace,
                key,
                record_key,
                ..
            }
            | StoreMutation::DeleteJson {
                namespace,
                key,
                record_key,
                ..
            } => (namespace.as_str(), key.as_str(), record_key.as_str()),
            _ => continue,
        };
        match namespace {
            LONG_TERM_CONTROL_REVISION_NAMESPACE => {
                let revision = bm_core::compact_runtime::json::from_value::<
                    LongTermMemoryControlRevision,
                >(control_mutation_value(mutation, preconditions)?)
                .map_err(|error| {
                    Error::config(
                        "memory_write_transaction_control_audit_binding_invalid",
                        format!("invalid control revision: {error}"),
                    )
                })?;
                let expected_key = scoped_long_term_control_storage_key(
                    &batch.scope.memory_space_id,
                    LONG_TERM_CONTROL_REVISION_NAMESPACE,
                    &revision.revision_id,
                )?;
                if key != expected_key || record_key != key {
                    return Err(Error::config(
                        "memory_write_transaction_control_audit_binding_invalid",
                        "control revision storage key does not match revision_id",
                    ));
                }
                required_record_ids
                    .insert(revision.transition.predecessor.owner_ref.owner_id.clone());
            }
            LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE => {
                let tombstone =
                    bm_core::compact_runtime::json::from_value::<LongTermMemoryTombstone>(
                        control_mutation_value(mutation, preconditions)?,
                    )
                    .map_err(|error| {
                        Error::config(
                            "memory_write_transaction_control_audit_binding_invalid",
                            format!("invalid control tombstone: {error}"),
                        )
                    })?;
                let expected_key = scoped_long_term_control_storage_key(
                    &batch.scope.memory_space_id,
                    LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
                    &tombstone.record_id,
                )?;
                if key != expected_key || record_key != key {
                    return Err(Error::config(
                        "memory_write_transaction_control_audit_binding_invalid",
                        "control tombstone storage key does not match record_id",
                    ));
                }
                required_record_ids.insert(tombstone.record_id);
            }
            LONG_TERM_GOVERNANCE_POLICY_NAMESPACE => {
                let policy = bm_core::compact_runtime::json::from_value::<
                    MemoryLongTermGovernancePolicy,
                >(control_mutation_value(mutation, preconditions)?)
                .map_err(|error| {
                    Error::config(
                        "memory_write_transaction_control_audit_binding_invalid",
                        format!("invalid governance policy: {error}"),
                    )
                })?;
                let expected_key = scoped_long_term_control_storage_key(
                    &batch.scope.memory_space_id,
                    LONG_TERM_GOVERNANCE_POLICY_NAMESPACE,
                    &policy.policy_id,
                )?;
                if key != expected_key || record_key != key {
                    return Err(Error::config(
                        "memory_write_transaction_control_audit_binding_invalid",
                        "governance policy storage key does not match policy_id",
                    ));
                }
                required_policy_ids.insert(policy.policy_id);
            }
            LONG_TERM_CONTROL_AUDIT_NAMESPACE => {
                let StoreMutation::PutJson { value, .. } = mutation else {
                    return Err(Error::config(
                        "memory_write_transaction_control_audit_binding_invalid",
                        "control audit history is append-only",
                    ));
                };
                let audit = bm_core::compact_runtime::json::from_value_ref::<
                    LongTermMemoryControlAuditEvent,
                >(value)
                .map_err(|error| {
                    Error::config(
                        "memory_write_transaction_control_audit_binding_invalid",
                        format!("invalid control audit event: {error}"),
                    )
                })?;
                let expected_key = scoped_long_term_control_storage_key(
                    &batch.scope.memory_space_id,
                    LONG_TERM_CONTROL_AUDIT_NAMESPACE,
                    &audit.event_id,
                )?;
                if key != expected_key || record_key != key {
                    return Err(Error::config(
                        "memory_write_transaction_control_audit_binding_invalid",
                        "control audit storage key does not match event_id",
                    ));
                }
                for effect in audit.effects {
                    match effect {
                        ControlEffectRef::Revision { transition, .. } => {
                            audited_record_ids.insert(transition.predecessor.owner_ref.owner_id);
                            if let Some(successor) = transition.successor {
                                audited_record_ids.insert(successor.owner_ref.owner_id);
                            }
                        }
                        ControlEffectRef::Tombstone { record_id, .. } => {
                            audited_record_ids.insert(record_id);
                        }
                        ControlEffectRef::Policy { policy_id, .. } => {
                            audited_policy_ids.insert(policy_id);
                        }
                    }
                }
            }
            _ => {}
        }
    }

    let missing_records = required_record_ids
        .difference(&audited_record_ids)
        .cloned()
        .collect::<Vec<_>>();
    let missing_policies = required_policy_ids
        .difference(&audited_policy_ids)
        .cloned()
        .collect::<Vec<_>>();
    if missing_records.is_empty() && missing_policies.is_empty() {
        return Ok(());
    }
    Err(Error::config(
        "memory_write_transaction_control_audit_binding_invalid",
        format!(
            "control audit does not cover records [{}] and policies [{}]",
            missing_records.join(","),
            missing_policies.join(",")
        ),
    ))
}

pub(super) fn control_mutation_value(
    mutation: &StoreMutation,
    preconditions: &[StoreJsonPrecondition],
) -> Result<serde_json::Value> {
    match mutation {
        StoreMutation::PutJson { value, .. } => Ok(value.clone()),
        StoreMutation::DeleteJson { namespace, key, .. } => preconditions
            .iter()
            .find_map(|precondition| match precondition {
                StoreJsonPrecondition::Exact {
                    namespace: expected_namespace,
                    key: expected_key,
                    value,
                } if expected_namespace == namespace && expected_key == key => Some(value.clone()),
                _ => None,
            })
            .ok_or_else(|| {
                Error::config(
                    "memory_write_transaction_control_audit_binding_invalid",
                    "control delete requires an exact precondition for audit binding",
                )
            }),
        _ => Err(Error::config(
            "memory_write_transaction_control_audit_binding_invalid",
            "control audit binding requires a JSON mutation",
        )),
    }
}

pub(super) fn validate_batch_mutation_namespaces(
    batch: &StoreMutationBatch,
    preconditions: &[StoreJsonPrecondition],
    mut get_blob: impl FnMut(&str, &str) -> Result<Option<Vec<u8>>>,
) -> Result<()> {
    for precondition in preconditions {
        let (namespace, key) = precondition.address();
        ensure_batch_json_address(namespace, key)?;
    }
    let precondition_index =
        crate::store_internal::transaction::PreconditionIndex::new(preconditions);
    for mutation in &batch.mutations {
        match mutation {
            StoreMutation::PutJson {
                namespace,
                key,
                value,
                ..
            } => {
                let decoder = ensure_batch_json_address(namespace, key)?;
                validate_typed_json_mutation(
                    decoder,
                    namespace,
                    key,
                    Some(value),
                    &precondition_index,
                    false,
                )?;
            }
            StoreMutation::DeleteJson { namespace, key, .. } => {
                let decoder = ensure_batch_json_address(namespace, key)?;
                validate_typed_json_mutation(
                    decoder,
                    namespace,
                    key,
                    None,
                    &precondition_index,
                    true,
                )?;
            }
            StoreMutation::PutBlob {
                namespace,
                key,
                value,
                ..
            } => {
                ensure_batch_blob_address(namespace, key, Some(value))?;
            }
            StoreMutation::DeleteBlob { namespace, key, .. } => {
                let existing = get_blob(namespace, key)?;
                ensure_batch_blob_address(namespace, key, existing.as_deref())?;
            }
            StoreMutation::AppendEvent { event } => {
                event.validate_current_schema("memory_write_transaction_preflight_failed")?;
            }
        }
    }
    Ok(())
}

pub(super) fn validate_typed_json_mutation(
    decoder: StoreJsonDecoderKind,
    namespace: &str,
    key: &str,
    put_value: Option<&serde_json::Value>,
    precondition_index: &crate::store_internal::transaction::PreconditionIndex<'_>,
    deleting: bool,
) -> Result<()> {
    if !matches!(
        decoder,
        StoreJsonDecoderKind::LongTermVersionMaterial
            | StoreJsonDecoderKind::LongTermHeadManifest
            | StoreJsonDecoderKind::LongTermVersionScopeManifest
            | StoreJsonDecoderKind::LongTermControlTombstone
            | StoreJsonDecoderKind::RuntimeSkillOwnerRecord
            | StoreJsonDecoderKind::RuntimeSkillScopeManifest
            | StoreJsonDecoderKind::MemoryMutationReceipt
            | StoreJsonDecoderKind::MemoryMutationAudit
            | StoreJsonDecoderKind::SubjectSoulLifecycleHead
            | StoreJsonDecoderKind::SubjectSoulRevisionMaterial
            | StoreJsonDecoderKind::SubjectSoulScopeManifest
            | StoreJsonDecoderKind::SubjectSoulGenerationTombstone
            | StoreJsonDecoderKind::RelationshipSourceConstitution
            | StoreJsonDecoderKind::RelationshipSourceScopeManifest
            | StoreJsonDecoderKind::SubjectSoulRelationshipProjection
            | StoreJsonDecoderKind::SubjectSoulOperationResult
            | StoreJsonDecoderKind::RelationshipSourceOperationResult
    ) {
        return Ok(());
    }
    let precondition = precondition_index.get_any(namespace, key);
    let prior_value = match precondition {
        Some(StoreJsonPrecondition::Exact { value, .. }) => Some(value),
        _ => None,
    };
    if matches!(
        decoder,
        StoreJsonDecoderKind::MemoryMutationReceipt | StoreJsonDecoderKind::MemoryMutationAudit
    ) && (deleting || !matches!(precondition, Some(StoreJsonPrecondition::Absent { .. })))
    {
        return Err(Error::config(
            "memory_write_transaction_typed_precondition_invalid",
            "mutation receipt and audit records are append-only and require Absent preconditions",
        ));
    }
    if matches!(
        decoder,
        StoreJsonDecoderKind::SubjectSoulOperationResult
            | StoreJsonDecoderKind::RelationshipSourceOperationResult
    ) && (deleting || !matches!(precondition, Some(StoreJsonPrecondition::Absent { .. })))
    {
        return Err(Error::config(
            "memory_write_transaction_typed_precondition_invalid",
            "Subject Soul durable operation results are append-only and require Absent preconditions",
        ));
    }
    if deleting && prior_value.is_none() {
        return Err(Error::config(
            "memory_write_transaction_typed_precondition_missing",
            format!("typed delete requires Exact precondition for {namespace}:{key}"),
        ));
    }
    if !deleting && precondition.is_none() {
        return Err(Error::config(
            "memory_write_transaction_typed_precondition_missing",
            format!("typed put requires Absent or Exact precondition for {namespace}:{key}"),
        ));
    }
    if decoder == StoreJsonDecoderKind::LongTermVersionMaterial
        && put_value.is_some()
        && !matches!(precondition, Some(StoreJsonPrecondition::Absent { .. }))
    {
        return Err(Error::config(
            "memory_write_transaction_typed_precondition_invalid",
            "immutable long-term material put requires Absent precondition",
        ));
    }
    if matches!(
        decoder,
        StoreJsonDecoderKind::SubjectSoulRevisionMaterial
            | StoreJsonDecoderKind::SubjectSoulGenerationTombstone
            | StoreJsonDecoderKind::RelationshipSourceConstitution
    ) && put_value.is_some()
        && !matches!(precondition, Some(StoreJsonPrecondition::Absent { .. }))
    {
        return Err(Error::config(
            "memory_write_transaction_typed_precondition_invalid",
            "immutable Soul/relationship material put requires Absent precondition",
        ));
    }
    if let Some(value) = prior_value {
        admit_store_json_document(
            namespace,
            key,
            value,
            "memory_write_transaction_typed_document_invalid",
        )?;
    }
    if let Some(value) = put_value {
        admit_store_json_document(
            namespace,
            key,
            value,
            "memory_write_transaction_typed_document_invalid",
        )?;
    }
    Ok(())
}

pub(super) fn ensure_batch_json_address(
    namespace: &str,
    key: &str,
) -> Result<StoreJsonDecoderKind> {
    admit_store_json_address(namespace, key, "memory_write_transaction_preflight_failed")
}

pub(super) fn ensure_json_snapshot_namespace(namespace: &str, stage: &'static str) -> Result<()> {
    admit_store_json_address(namespace, "_namespace_probe", stage).map(|_| ())
}

pub(super) fn ensure_batch_blob_address(
    namespace: &str,
    key: &str,
    value: Option<&[u8]>,
) -> Result<StoreBlobDecoderKind> {
    match classify_store_blob_address(namespace, key, value)? {
        StoreAddressAdmission::Active(kind) => Ok(kind),
        StoreAddressAdmission::ForbiddenLegacy(kind) => Err(Error::config(
            "memory_write_transaction_preflight_failed",
            format!("forbidden legacy blob address {namespace}:{key} ({kind:?})"),
        )),
        StoreAddressAdmission::Unknown => Err(Error::config(
            "memory_write_transaction_preflight_failed",
            format!("unsupported blob namespace {namespace}"),
        )),
    }
}

pub(super) fn ensure_snapshot_blob_address(
    namespace: &str,
    key: &str,
    value: Option<&[u8]>,
) -> Result<StoreBlobDecoderKind> {
    match classify_store_blob_address(namespace, key, value)? {
        StoreAddressAdmission::Active(kind) => Ok(kind),
        StoreAddressAdmission::ForbiddenLegacy(kind) => Err(Error::config(
            "store_snapshot_import",
            format!("forbidden legacy blob address {namespace}:{key} ({kind:?})"),
        )),
        StoreAddressAdmission::Unknown => Err(Error::config(
            "store_snapshot_import",
            format!("unknown blob namespace {namespace}"),
        )),
    }
}

pub(super) fn memory_write_transaction_preflight_error(error: Error) -> Error {
    if error.stage() == "memory_write_transaction_preflight_failed" {
        error
    } else {
        Error::storage("memory_write_transaction_preflight_failed", error)
    }
}

pub(super) fn memory_write_transaction_preflight_error_for_authority(
    error: Error,
    subject_soul_authorized: bool,
) -> Error {
    if subject_soul_authorized
        && (error.stage().contains("budget") || error.stage().contains("capacity"))
    {
        Error::config("subject_soul_store_capacity", error.to_string())
    } else {
        memory_write_transaction_preflight_error(error)
    }
}

pub(super) fn memory_write_transaction_commit_error(
    error: Error,
    subject_soul_authorized: bool,
) -> Error {
    if subject_soul_authorized
        && matches!(error.stage(), "store_budget_exceeded" | "store_event_log")
    {
        return Error::config("subject_soul_store_capacity", error.to_string());
    }
    match error.stage() {
        "store_budget_exceeded" | "store_event_log" | "store_snapshot_import" => {
            memory_write_transaction_preflight_error(error)
        }
        "memory_write_transaction_precondition_failed"
        | "memory_write_transaction_evidence_source_ref_post_image_invalid"
        | "store_transaction_busy"
        | crate::store_internal::error::STORE_MEDIUM_CAPACITY_STAGE
        | "memory_write_transaction_repair_required" => error,
        _ => Error::storage("memory_write_transaction_commit_failed", error),
    }
}

pub(crate) fn snapshot_namespace_requires_private_export(namespace: &str) -> bool {
    use crate::store_internal::schema::{
        lookup_blob_namespace_contract, lookup_json_namespace_contract, StoreArchiveDocumentPolicy,
    };
    let policy = lookup_json_namespace_contract(namespace)
        .map(|c| c.archive_document_policy)
        .or_else(|| lookup_blob_namespace_contract(namespace).map(|c| c.archive_document_policy));
    !matches!(policy, Some(StoreArchiveDocumentPolicy::PublicClosure))
}

pub(crate) fn snapshot_key_requires_private_export(key: &str) -> bool {
    key.contains("private_garden")
        || key.contains("private_doc")
        || key.contains("mental_privacy")
        || key.contains("inner_life")
        || key.contains("self_model")
        || key.contains("self_continuity")
        || key.contains("conversation_transcript")
        || key.contains("conversation_transcript_derived_ref")
        || key.contains("conversation_transcript_query")
}

pub(crate) fn snapshot_json_requires_private_export(
    namespace: &str,
    value: &serde_json::Value,
) -> bool {
    snapshot_namespace_requires_private_export(namespace)
        || value
            .get("privacy")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|privacy| {
                matches!(
                    privacy,
                    "private_garden" | "soul_private" | "operator_diagnostic"
                )
            })
}

impl StoreEventLog for StorePlatform {
    #[cfg(feature = "nonproduction-replay-harness")]
    fn append_event(&self, event: MemoryStoreEvent) -> Result<()> {
        self.append_validated_event(event)
    }

    #[cfg(any(test, feature = "nonproduction-replay-harness"))]
    fn read_events(&self) -> Result<Vec<MemoryStoreEvent>> {
        self.engine.read_events()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RuntimeLifecycleStoreBinding<'a> {
    Direct,
    Transaction {
        operation: &'a str,
        transaction_id: &'a str,
    },
}

pub(crate) fn materialize_runtime_lifecycle_store_event(
    event: &RuntimeLifecycleEvent,
    binding: RuntimeLifecycleStoreBinding<'_>,
) -> Result<MemoryStoreEvent> {
    event.validate_for_recording()?;
    let event_value = bm_core::compact_runtime::json::to_value(event)
        .map_err(|error| Error::config("runtime_lifecycle_event", error.to_string()))?;
    let content_hash = stable_hash_json(&event_value)?;
    let kind = match event.kind {
        RuntimeLifecycleEventKind::RuntimeLifecycle => MemoryStoreEventKind::RuntimeLifecycle,
        RuntimeLifecycleEventKind::OperatorAction => MemoryStoreEventKind::OperatorAction,
    };
    let operation = match binding {
        RuntimeLifecycleStoreBinding::Direct => event.operation.as_str(),
        RuntimeLifecycleStoreBinding::Transaction { operation, .. } => operation,
    };
    let mut store_event = MemoryStoreEvent::new(
        event.event_id.clone(),
        kind,
        StoreEventScope::system(event.operation.as_str()),
        event.timestamp_unix_secs,
    )
    .with_plane("runtime_lifecycle")
    .with_record_key(event.operation.as_str())
    .with_content_hash(content_hash)
    .with_payload("runtime_operation", event.operation.as_str())
    .with_payload("operation", operation)
    .with_payload("trigger", event.trigger.as_str())
    .with_payload("disposition", event.disposition.as_str())
    .with_payload("effect", event.effect.as_str())
    .with_payload("profile", event.profile.as_str())
    .with_payload("mode", event.mode.as_str())
    .with_payload(
        "pressure",
        format!("{:?}", event.pressure).to_ascii_lowercase(),
    )
    .with_payload("reason", event.reason.clone())
    .with_payload("success", event.success().to_string())
    .with_payload("result", event.result())
    .with_payload("result_summary", event.result_summary())
    .with_payload("error_stage", event.error_stage.clone().unwrap_or_default());
    if let RuntimeLifecycleStoreBinding::Transaction { transaction_id, .. } = binding {
        store_event = store_event.with_payload("transaction_id", transaction_id);
    }
    for (key, value) in event.payload() {
        store_event = store_event.with_payload(key.clone(), value.clone());
    }
    Ok(store_event)
}

impl RuntimeLifecycleEventSink for StorePlatform {
    fn record_lifecycle_event(&self, event: RuntimeLifecycleEvent) -> Result<()> {
        self.append_validated_event(materialize_runtime_lifecycle_store_event(
            &event,
            RuntimeLifecycleStoreBinding::Direct,
        )?)
    }
}

impl Platform for StorePlatform {
    fn memory_system_kind(&self) -> MemorySystemKind {
        self.config.memory_system_kind
    }

    fn runtime_lifecycle_event_sink(&self) -> Arc<dyn bm_core::runtime::RuntimeLifecycleEventSink> {
        Arc::new(self.clone())
    }

    fn state_fs(&self) -> Arc<dyn StateFs> {
        Arc::new(self.clone())
    }

    fn skill_storage(&self) -> Arc<dyn SkillStorage> {
        Arc::new(self.clone())
    }

    fn skill_meta_store(&self) -> Arc<dyn SkillMetaStore> {
        Arc::new(self.clone())
    }

    fn active_work_store(&self) -> Arc<dyn ActiveWorkStore> {
        Arc::new(self.clone())
    }

    fn memory_store(&self) -> Arc<dyn MemoryStore> {
        Arc::new(self.clone())
    }

    fn conversation_transcript_store(&self) -> Arc<dyn ConversationTranscriptStore> {
        Arc::new(self.clone())
    }

    fn session_summary_store(&self) -> Arc<dyn SessionSummaryStore> {
        Arc::new(self.clone())
    }

    fn long_term_memory_extraction_state_store(
        &self,
    ) -> Arc<dyn LongTermMemoryExtractionStateStore> {
        Arc::new(self.clone())
    }

    fn continuity_capsule_store(&self) -> Arc<dyn ContinuityCapsuleStore> {
        Arc::new(self.clone())
    }

    fn turn_ledger_store(&self) -> Arc<dyn TurnLedgerStore> {
        Arc::new(self.clone())
    }

    fn self_model_store(&self) -> Arc<dyn SelfModelStore> {
        Arc::new(self.clone())
    }

    fn self_authored_core_store(&self) -> Arc<dyn SelfAuthoredCoreStore> {
        Arc::new(self.clone())
    }

    fn core_revision_ledger_store(&self) -> Arc<dyn CoreRevisionLedgerStore> {
        Arc::new(self.clone())
    }

    fn self_continuity_store(&self) -> Arc<dyn SelfContinuityStore> {
        Arc::new(self.clone())
    }

    fn relationship_constitution_store(&self) -> Arc<dyn RelationshipConstitutionStore> {
        Arc::new(self.clone())
    }

    fn relationship_portfolio_store(&self) -> Arc<dyn RelationshipPortfolioStore> {
        Arc::new(self.clone())
    }

    fn relationship_topology_store(&self) -> Arc<dyn RelationshipTopologyStore> {
        Arc::new(self.clone())
    }

    fn execution_state_store(&self) -> Arc<dyn ExecutionStateStore> {
        Arc::new(self.clone())
    }

    fn world_sense_store(&self) -> Arc<dyn WorldSenseStore> {
        Arc::new(self.clone())
    }

    fn outer_voice_store(&self) -> Arc<dyn OuterVoiceStore> {
        Arc::new(self.clone())
    }

    fn autonomy_strategy_store(&self) -> Arc<dyn AutonomyStrategyStore> {
        Arc::new(self.clone())
    }

    fn inner_life_store(&self) -> Arc<dyn InnerLifeStore> {
        Arc::new(self.clone())
    }

    fn felt_significance_store(&self) -> Arc<dyn FeltSignificanceStore> {
        Arc::new(self.clone())
    }

    fn temperament_continuity_store(&self) -> Arc<dyn TemperamentContinuityStore> {
        Arc::new(self.clone())
    }

    fn inner_conflict_store(&self) -> Arc<dyn InnerConflictStore> {
        Arc::new(self.clone())
    }

    fn mental_privacy_store(&self) -> Arc<dyn MentalPrivacyStore> {
        Arc::new(self.clone())
    }

    fn private_doc_store(&self) -> Arc<dyn PrivateDocStore> {
        Arc::new(self.clone())
    }

    fn private_garden_store(&self) -> Arc<dyn PrivateGardenStore> {
        Arc::new(self.clone())
    }

    fn turn_continuity_evidence_store(&self) -> Arc<dyn TurnContinuityEvidenceStore> {
        Arc::new(self.clone())
    }

    fn remind_at_store(&self) -> Arc<dyn RemindAtStore> {
        Arc::new(self.clone())
    }

    fn task_store(&self) -> Arc<dyn TaskStore> {
        Arc::new(self.clone())
    }

    fn task_run_store(&self) -> Arc<dyn TaskRunStore> {
        Arc::new(self.clone())
    }

    fn task_artifact_store(&self) -> Arc<dyn TaskArtifactStore> {
        Arc::new(self.clone())
    }

    fn task_learning_store(&self) -> Arc<dyn TaskLearningStore> {
        Arc::new(self.clone())
    }
}

impl StateFs for StorePlatform {
    fn read(&self, rel_path: &str) -> Result<Option<Vec<u8>>> {
        self.engine.get_blob("state_fs", rel_path)
    }

    fn write(&self, rel_path: &str, data: &[u8]) -> Result<()> {
        self.blob_put("state_fs", rel_path, data)
    }

    fn remove(&self, rel_path: &str) -> Result<()> {
        self.blob_delete("state_fs", rel_path).map(|_| ())
    }

    fn list_dir(&self, rel_path: &str) -> Result<Vec<String>> {
        let prefix = rel_path.trim_end_matches('/');
        let prefix = if prefix.is_empty() {
            String::new()
        } else {
            format!("{prefix}/")
        };
        let mut out = self
            .engine
            .list_blob_keys("state_fs")?
            .into_iter()
            .filter_map(|key| key.strip_prefix(&prefix).map(ToString::to_string))
            .collect::<Vec<_>>();
        out.compact_sort();
        Ok(out)
    }
}

impl SkillStorage for StorePlatform {
    fn list_names(&self) -> Result<Vec<String>> {
        self.engine.list_blob_keys("skills")
    }

    fn read(&self, name: &str) -> Result<Vec<u8>> {
        Ok(self.engine.get_blob("skills", name)?.unwrap_or_default())
    }

    fn write(&self, name: &str, content: &[u8]) -> Result<()> {
        self.commit_recall_indexed_mutations(
            "skill.write",
            self.recall_scope(),
            vec![StoreMutation::PutBlob {
                namespace: "skills".to_string(),
                key: name.to_string(),
                value: content.to_vec(),
                event_kind: MemoryStoreEventKind::MemoryWrite,
                plane: "skills".to_string(),
                record_key: name.to_string(),
            }],
            Vec::new(),
        )?;
        Ok(())
    }

    fn remove(&self, name: &str) -> Result<()> {
        if self.engine.get_blob("skills", name)?.is_none() {
            return Ok(());
        }
        self.commit_recall_indexed_mutations(
            "skill.delete",
            self.recall_scope(),
            vec![StoreMutation::DeleteBlob {
                namespace: "skills".to_string(),
                key: name.to_string(),
                event_kind: MemoryStoreEventKind::MemoryDelete,
                plane: "skills".to_string(),
                record_key: name.to_string(),
            }],
            Vec::new(),
        )?;
        Ok(())
    }
}

impl SkillMetaStore for StorePlatform {
    fn read_meta(&self) -> Result<(Vec<String>, Vec<String>)> {
        let order = self
            .json_get::<Vec<String>>("skill_meta", "order")?
            .unwrap_or_default();
        let disabled = self
            .json_get::<Vec<String>>("skill_meta", "disabled")?
            .unwrap_or_default();
        Ok((order, disabled))
    }

    fn write_meta(&self, order: &[String], disabled: &[String]) -> Result<()> {
        self.json_put("skill_meta", "order", &order.to_vec())?;
        self.json_put("skill_meta", "disabled", &disabled.to_vec())
    }
}

macro_rules! impl_keyed_json_store {
    ($trait_name:path, $value_ty:path, $namespace:literal) => {
        impl $trait_name for StorePlatform {
            fn get(&self, key: &str) -> Result<Option<$value_ty>> {
                self.json_get($namespace, key)
            }

            fn set(&self, key: &str, value: &$value_ty) -> Result<()> {
                self.json_put($namespace, key, value)
            }

            fn clear(&self, key: &str) -> Result<()> {
                self.json_delete($namespace, key).map(|_| ())
            }
        }
    };
}

macro_rules! impl_sealed_soul_json_store {
    ($trait_name:path, $value_ty:path, $namespace:literal) => {
        impl $trait_name for StorePlatform {
            fn get(&self, _key: &str) -> Result<Option<$value_ty>> {
                Ok(None)
            }

            fn set(&self, _key: &str, _value: &$value_ty) -> Result<()> {
                Err(Error::config_code(
                    $namespace,
                    "verified_soul_view_required",
                ))
            }

            fn clear(&self, _key: &str) -> Result<()> {
                Err(Error::config_code(
                    $namespace,
                    "verified_soul_view_required",
                ))
            }
        }
    };
}

impl_keyed_json_store!(ExecutionStateStore, ExecutionState, "execution_state");

impl_keyed_json_store!(
    LongTermMemoryExtractionStateStore,
    LongTermMemoryExtractionState,
    "long_term_extraction_state"
);

impl_sealed_soul_json_store!(SelfModelStore, SelfModel, "self_model");

impl_sealed_soul_json_store!(
    SelfAuthoredCoreStore,
    SelfAuthoredCore,
    "self_authored_core"
);

impl_sealed_soul_json_store!(
    CoreRevisionLedgerStore,
    CoreRevisionLedger,
    "core_revision_ledger"
);

impl_sealed_soul_json_store!(SelfContinuityStore, SelfContinuity, "self_continuity");

impl RelationshipConstitutionStore for StorePlatform {
    fn get(&self, _key: &str) -> Result<Option<RelationshipConstitution>> {
        Ok(None)
    }

    fn set(&self, _key: &str, _value: &RelationshipConstitution) -> Result<()> {
        Err(Error::config(
            "relationship_constitution",
            "legacy relationship_constitution namespace retired; use relationship_source_constitutions",
        ))
    }

    fn clear(&self, _key: &str) -> Result<()> {
        Err(Error::config(
            "relationship_constitution",
            "legacy relationship_constitution namespace retired; use relationship_source_constitutions",
        ))
    }
}

impl_sealed_soul_json_store!(
    RelationshipPortfolioStore,
    RelationshipPortfolio,
    "relationship_portfolio"
);

impl_sealed_soul_json_store!(
    RelationshipTopologyStore,
    RelationshipTopology,
    "relationship_topology"
);

impl_keyed_json_store!(WorldSenseStore, WorldSense, "world_sense");

impl_sealed_soul_json_store!(OuterVoiceStore, OuterVoice, "outer_voice");

impl_sealed_soul_json_store!(AutonomyStrategyStore, AutonomyStrategy, "autonomy_strategy");

impl_sealed_soul_json_store!(InnerLifeStore, InnerLife, "inner_life");

impl_sealed_soul_json_store!(FeltSignificanceStore, FeltSignificance, "felt_significance");

impl_sealed_soul_json_store!(
    TemperamentContinuityStore,
    TemperamentContinuity,
    "temperament_continuity"
);

impl_sealed_soul_json_store!(InnerConflictStore, InnerConflict, "inner_conflict");

impl_sealed_soul_json_store!(MentalPrivacyStore, MentalPrivacyState, "mental_privacy");

impl_sealed_soul_json_store!(PrivateDocStore, PrivateDocWorkspace, "private_doc");

impl MemoryStore for StorePlatform {
    fn get_memory(&self) -> Result<String> {
        Ok(self
            .engine
            .get_blob("memory", "MEMORY.md")?
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
            .unwrap_or_default())
    }

    fn set_memory(&self, content: &str) -> Result<()> {
        self.put_archive_blob_owner(
            "archive.memory.write",
            "memory",
            "MEMORY.md",
            content.as_bytes(),
        )
    }

    fn list_daily_note_names(&self, recent_n: usize) -> Result<Vec<String>> {
        let mut names = self.engine.list_blob_keys("daily")?;
        names.compact_sort_by(|a, b| b.cmp(a));
        names.truncate(recent_n);
        Ok(names)
    }

    fn get_daily_note(&self, name: &str) -> Result<String> {
        Ok(self
            .engine
            .get_blob("daily", name)?
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
            .unwrap_or_default())
    }

    fn write_daily_note(&self, name: &str, content: &str) -> Result<()> {
        let _transaction_guard = self.lock_transaction("archive_recall_daily_write")?;
        let manifest_key = ArchiveRecallAddress::key(
            &self.config.event_scope.memory_space_id,
            &self.config.event_scope.subject_id,
            RecallIndexAddressKind::Blob,
            "daily",
            name,
        )?;
        let (previous, _) = self.load_typed_recall_index::<ArchiveRecallAddress>(&manifest_key)?;
        let previous_entries = previous
            .as_ref()
            .map(|index| index.entries.as_slice())
            .unwrap_or(&[]);
        let address = RecallIndexAddress::blob(
            "daily",
            name,
            next_entry_revision(
                previous_entries,
                RecallIndexAddressKind::Blob,
                "daily",
                name,
            ),
            current_unix_secs(),
            content.as_bytes(),
        )?;
        let index = self.plan_archive_index_upsert(address)?;
        self.commit_recall_indexed_mutations(
            "archive.daily.write",
            self.recall_scope(),
            vec![StoreMutation::PutBlob {
                namespace: "daily".to_string(),
                key: name.to_string(),
                value: content.as_bytes().to_vec(),
                event_kind: MemoryStoreEventKind::MemoryWrite,
                plane: "daily".to_string(),
                record_key: name.to_string(),
            }],
            vec![index],
        )?;
        Ok(())
    }
}
