//! Post-image validators, control-plane manifest closure, and canonical event synthesis
//! for `GovernedCommitCoordinator`.

use std::collections::{BTreeMap, BTreeSet};

use bm_core::compact_runtime::CompactBTreeExt;
use bm_core::memory::{
    scoped_long_term_control_storage_key, ControlEffectRef, LongTermMemoryControlAuditEvent,
    LongTermMemoryControlRevision, LongTermMemoryTombstone, MemoryLongTermGovernancePolicy,
    MemoryMutationOperationKind, MemoryMutationReceipt, LONG_TERM_CONTROL_AUDIT_NAMESPACE,
    LONG_TERM_CONTROL_REVISION_NAMESPACE, LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
    LONG_TERM_GOVERNANCE_POLICY_NAMESPACE, MEMORY_MUTATION_RECEIPT_NAMESPACE,
};
use bm_core::{Error, Result};
use serde_json::Value;

use crate::runtime::recall_store::graph_facet::{
    graph_effect_event_scope, graph_transaction_scopes,
};
use crate::runtime::recall_store::manifests::{
    control_plane_scope_manifest_key, ControlPlaneScopeEntry, ControlPlaneScopeManifest,
    CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE,
};
use crate::runtime::soul_store::withdrawal::merge_json_preconditions;
use crate::storage::backend::{sha256_bytes, StorageSnapshot};
use crate::storage::config::StoreCapacityBudget;
use crate::storage::schema::{COMPACTION_CHECKPOINT_NAMESPACE, COMPACTION_GOVERNANCE_NAMESPACE};
use crate::storage::transcript_index::is_derived_transcript_query_namespace;
use crate::storage::types::{
    MemoryStoreEvent, MemoryStoreEventKind, Mutation, Precondition, StoreEventScope, WriteBatch,
};

use super::evidence_validators::validate_unique_governance_policies_in_batch;
use super::governed_commit::GovernedOperationSpec;
use super::{next_event_id, stable_hash_bytes_hex, stable_hash_json};

const CONTINUITY_CAPSULE_NAMESPACE: &str = "continuity_capsule";

pub(crate) fn is_long_term_control_json_namespace(namespace: &str) -> bool {
    matches!(
        namespace,
        LONG_TERM_CONTROL_REVISION_NAMESPACE
            | LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE
            | LONG_TERM_CONTROL_AUDIT_NAMESPACE
            | LONG_TERM_GOVERNANCE_POLICY_NAMESPACE
    )
}

fn validate_control_document_for_scope(
    namespace: &str,
    key: &str,
    value: &Value,
    memory_space_id: &str,
    _control_owner_id: &str,
) -> Result<()> {
    let stage = "control_plane_scope_manifest";
    fn invalid(kind: &str, e: impl std::fmt::Display) -> Error {
        Error::config(
            "control_plane_scope_manifest",
            format!("invalid {kind}: {e}"),
        )
    }
    let expected_key = match namespace {
        LONG_TERM_CONTROL_REVISION_NAMESPACE => {
            let doc: LongTermMemoryControlRevision =
                bm_core::compact_runtime::json::from_value_ref(value)
                    .map_err(|e| invalid("control revision", e))?;
            doc.validate_contract()
                .map_err(|e| invalid("control revision", e))?;
            if doc.memory_space_id != memory_space_id || doc.factual_owner_id != memory_space_id {
                return Err(invalid("control scope", "revision scope mismatch"));
            }
            scoped_long_term_control_storage_key(memory_space_id, namespace, &doc.revision_id)?
        }
        LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE => {
            let doc: LongTermMemoryTombstone =
                bm_core::compact_runtime::json::from_value_ref(value)
                    .map_err(|e| invalid("control tombstone", e))?;
            doc.validate_contract()
                .map_err(|e| invalid("control tombstone", e))?;
            if doc.memory_space_id != memory_space_id || doc.factual_owner_id != memory_space_id {
                return Err(invalid("control scope", "tombstone scope mismatch"));
            }
            scoped_long_term_control_storage_key(memory_space_id, namespace, &doc.record_id)?
        }
        LONG_TERM_CONTROL_AUDIT_NAMESPACE => {
            let doc: LongTermMemoryControlAuditEvent =
                bm_core::compact_runtime::json::from_value_ref(value)
                    .map_err(|e| invalid("control audit", e))?;
            if doc.memory_space_id.as_deref() != Some(memory_space_id)
                || doc.factual_owner_id != memory_space_id
            {
                return Err(invalid("control scope", "audit scope mismatch"));
            }
            scoped_long_term_control_storage_key(memory_space_id, namespace, &doc.event_id)?
        }
        LONG_TERM_GOVERNANCE_POLICY_NAMESPACE => {
            let doc: MemoryLongTermGovernancePolicy =
                bm_core::compact_runtime::json::from_value_ref(value)
                    .map_err(|e| invalid("governance policy", e))?;
            doc.validate_contract()
                .map_err(|e| invalid("governance policy", e))?;
            if doc.memory_space_id != memory_space_id {
                return Err(invalid("control scope", "policy scope mismatch"));
            }
            scoped_long_term_control_storage_key(memory_space_id, namespace, &doc.policy_id)?
        }
        _ => {
            return Err(Error::config(
                stage,
                format!("unexpected control-plane namespace {namespace}"),
            ));
        }
    };
    if key != expected_key {
        return Err(Error::config(
            stage,
            "control-plane document key does not match canonical scope address",
        ));
    }
    Ok(())
}

/// Appends OCC-protected `ControlPlaneScopeManifest` closure mutations whenever a batch
/// mutates any LongTerm control-plane namespace.
pub(crate) fn append_control_plane_scope_manifest_closure_in_snapshot(
    snap: &dyn StorageSnapshot,
    capacity: StoreCapacityBudget,
    scope: &StoreEventScope,
    batch: &mut WriteBatch,
) -> Result<()> {
    if batch.mutations.iter().any(|m| {
        matches!(
            m,
            Mutation::PutJson { namespace, .. }
                | Mutation::DeleteJson { namespace, .. }
                | Mutation::DeleteJsonIfPresent { namespace, .. }
                if namespace == CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE
        )
    }) {
        return Err(Error::invalid_input(
            "control_plane_scope_manifest",
            "control-plane scope manifest is derived only by the governed commit coordinator",
        ));
    }
    let control_mutations: Vec<Mutation> = batch
        .mutations
        .iter()
        .filter(|m| match m {
            Mutation::PutJson { namespace, .. }
            | Mutation::DeleteJson { namespace, .. }
            | Mutation::DeleteJsonIfPresent { namespace, .. } => {
                is_long_term_control_json_namespace(namespace)
            }
            _ => false,
        })
        .cloned()
        .collect();
    if control_mutations.is_empty() {
        return Ok(());
    }

    let control_owner_id = scope.memory_space_id.as_str();
    let manifest_key = control_plane_scope_manifest_key(&scope.memory_space_id, control_owner_id)?;
    let previous_value = snap.get_json(CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE, &manifest_key)?;
    let previous = previous_value
        .clone()
        .map(|value| {
            bm_core::compact_runtime::json::from_value::<ControlPlaneScopeManifest>(value).map_err(
                |error| {
                    Error::config(
                        "control_plane_scope_manifest",
                        format!("existing manifest decode failed: {error}"),
                    )
                },
            )
        })
        .transpose()?;
    if let Some(previous) = previous.as_ref() {
        previous.validate(capacity.kv_max_entries)?;
        if previous.physical_key != manifest_key
            || previous.memory_space_id != scope.memory_space_id
            || previous.mounted_subject_id != control_owner_id
        {
            return Err(Error::config(
                "control_plane_scope_manifest",
                "existing control-plane manifest differs from the transaction scope",
            ));
        }
    }

    let mut entries: BTreeMap<(String, String), ControlPlaneScopeEntry> = previous
        .as_ref()
        .map(|manifest| {
            manifest
                .entries
                .iter()
                .cloned()
                .map(|entry| ((entry.namespace.clone(), entry.key.clone()), entry))
                .collect_btree_map()
        })
        .unwrap_or_default();

    for mutation in control_mutations {
        match mutation {
            Mutation::PutJson {
                namespace,
                key,
                value,
            } => {
                validate_control_document_for_scope(
                    &namespace,
                    &key,
                    &value,
                    &scope.memory_space_id,
                    control_owner_id,
                )?;
                entries.insert(
                    (namespace.clone(), key.clone()),
                    ControlPlaneScopeEntry::from_json(&namespace, &key, &value)?,
                );
            }
            Mutation::DeleteJson { namespace, key }
            | Mutation::DeleteJsonIfPresent { namespace, key } => {
                if entries.remove(&(namespace, key)).is_none() {
                    return Err(Error::config(
                        "control_plane_scope_manifest",
                        "control-plane delete is outside the exact subject manifest",
                    ));
                }
            }
            _ => unreachable!("filtered control-plane JSON mutation"),
        }
    }

    let manifest_precondition = match previous_value {
        Some(expected) => Precondition::JsonExact {
            namespace: CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE.to_string(),
            key: manifest_key.clone(),
            expected,
        },
        None => Precondition::JsonAbsent {
            namespace: CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE.to_string(),
            key: manifest_key.clone(),
        },
    };
    merge_json_preconditions(&mut batch.preconditions, [manifest_precondition])?;

    let next = ControlPlaneScopeManifest::build(
        previous
            .as_ref()
            .map(|manifest| manifest.revision.saturating_add(1))
            .unwrap_or(1),
        &scope.memory_space_id,
        control_owner_id,
        entries.into_values(),
        capacity.kv_max_entries,
    )?;
    batch.mutations.push(Mutation::PutJson {
        namespace: CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE.to_string(),
        key: manifest_key,
        value: bm_core::compact_runtime::json::to_value(next)
            .map_err(|error| Error::config("control_plane_scope_manifest", error.to_string()))?,
    });
    Ok(())
}

/// Rejects compaction checkpoint/governance writes outside a `ConversationCompaction` operation.
pub(crate) fn validate_compaction_checkpoint_guard(
    batch: &WriteBatch,
    operation: Option<&GovernedOperationSpec>,
) -> Result<()> {
    let writes_compaction = batch.mutations.iter().any(|m| {
        matches!(
            m,
            Mutation::PutJson { namespace, .. }
                if namespace == COMPACTION_CHECKPOINT_NAMESPACE
                    || namespace == COMPACTION_GOVERNANCE_NAMESPACE
        )
    });
    if writes_compaction
        && operation.is_none_or(|op| {
            op.identity.operation_kind() != MemoryMutationOperationKind::ConversationCompaction
        })
    {
        return Err(Error::config_code(
            "conversation_compaction_checkpoint",
            "checkpoint_requires_governed_operation",
        ));
    }
    Ok(())
}

fn control_mutation_value(
    snap: &dyn StorageSnapshot,
    mutation: &Mutation,
    preconditions: &[Precondition],
) -> Result<Value> {
    match mutation {
        Mutation::PutJson { value, .. } => Ok(value.clone()),
        Mutation::DeleteJson { namespace, key }
        | Mutation::DeleteJsonIfPresent { namespace, key } => {
            if let Some(expected) = preconditions.iter().find_map(|p| match p {
                Precondition::JsonExact {
                    namespace: ns,
                    key: k,
                    expected,
                } if ns == namespace && k == key => Some(expected.clone()),
                _ => None,
            }) {
                return Ok(expected);
            }
            snap.get_json(namespace, key)?.ok_or_else(|| {
                Error::config(
                    "memory_write_transaction_control_audit_binding_invalid",
                    "deleted control record is absent from preconditions and snapshot",
                )
            })
        }
        _ => Err(Error::config(
            "memory_write_transaction_control_audit_binding_invalid",
            "control metadata mutation must be JSON",
        )),
    }
}

/// Verifies mutual closure between control-plane metadata and append-only audit events.
pub(crate) fn validate_control_audit_closure_in_batch(
    snap: &dyn StorageSnapshot,
    scope: &StoreEventScope,
    batch: &WriteBatch,
) -> Result<()> {
    let control_mutated = batch.mutations.iter().any(|m| match m {
        Mutation::PutJson { namespace, .. }
        | Mutation::DeleteJson { namespace, .. }
        | Mutation::DeleteJsonIfPresent { namespace, .. } => matches!(
            namespace.as_str(),
            LONG_TERM_CONTROL_REVISION_NAMESPACE
                | LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE
                | LONG_TERM_GOVERNANCE_POLICY_NAMESPACE
        ),
        _ => false,
    });
    let audit_mutated = batch.mutations.iter().any(|m| match m {
        Mutation::PutJson { namespace, .. }
        | Mutation::DeleteJson { namespace, .. }
        | Mutation::DeleteJsonIfPresent { namespace, .. } => {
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
    validate_unique_governance_policies_in_batch(snap, &scope.memory_space_id, batch)?;

    let stage = "memory_write_transaction_control_audit_binding_invalid";
    let mut required_record_ids = BTreeSet::new();
    let mut required_policy_ids = BTreeSet::new();
    let mut audited_record_ids = BTreeSet::new();
    let mut audited_policy_ids = BTreeSet::new();

    for mutation in &batch.mutations {
        let (namespace, key) = match mutation {
            Mutation::PutJson { namespace, key, .. }
            | Mutation::DeleteJson { namespace, key }
            | Mutation::DeleteJsonIfPresent { namespace, key } => {
                (namespace.as_str(), key.as_str())
            }
            _ => continue,
        };
        match namespace {
            LONG_TERM_CONTROL_REVISION_NAMESPACE => {
                let raw = control_mutation_value(snap, mutation, &batch.preconditions)?;
                let rev: LongTermMemoryControlRevision =
                    bm_core::compact_runtime::json::from_value(raw).map_err(|e| {
                        Error::config(stage, format!("invalid control revision: {e}"))
                    })?;
                let expected_key = scoped_long_term_control_storage_key(
                    &scope.memory_space_id,
                    LONG_TERM_CONTROL_REVISION_NAMESPACE,
                    &rev.revision_id,
                )?;
                if key != expected_key {
                    return Err(Error::config(
                        stage,
                        "control revision storage key does not match revision_id",
                    ));
                }
                required_record_ids.insert(rev.transition.predecessor.owner_ref.owner_id);
            }
            LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE => {
                let raw = control_mutation_value(snap, mutation, &batch.preconditions)?;
                let tomb: LongTermMemoryTombstone = bm_core::compact_runtime::json::from_value(raw)
                    .map_err(|e| Error::config(stage, format!("invalid control tombstone: {e}")))?;
                let expected_key = scoped_long_term_control_storage_key(
                    &scope.memory_space_id,
                    LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
                    &tomb.record_id,
                )?;
                if key != expected_key {
                    return Err(Error::config(
                        stage,
                        "control tombstone storage key does not match record_id",
                    ));
                }
                required_record_ids.insert(tomb.record_id);
            }
            LONG_TERM_GOVERNANCE_POLICY_NAMESPACE => {
                let raw = control_mutation_value(snap, mutation, &batch.preconditions)?;
                let policy: MemoryLongTermGovernancePolicy =
                    bm_core::compact_runtime::json::from_value(raw).map_err(|e| {
                        Error::config(stage, format!("invalid governance policy: {e}"))
                    })?;
                let expected_key = scoped_long_term_control_storage_key(
                    &scope.memory_space_id,
                    LONG_TERM_GOVERNANCE_POLICY_NAMESPACE,
                    &policy.policy_id,
                )?;
                if key != expected_key {
                    return Err(Error::config(
                        stage,
                        "governance policy storage key does not match policy_id",
                    ));
                }
                required_policy_ids.insert(policy.policy_id);
            }
            LONG_TERM_CONTROL_AUDIT_NAMESPACE => {
                let Mutation::PutJson { value, .. } = mutation else {
                    return Err(Error::config(stage, "control audit history is append-only"));
                };
                let audit: LongTermMemoryControlAuditEvent =
                    bm_core::compact_runtime::json::from_value_ref(value)
                        .map_err(|e| Error::config(stage, format!("invalid control audit: {e}")))?;
                let expected_key = scoped_long_term_control_storage_key(
                    &scope.memory_space_id,
                    LONG_TERM_CONTROL_AUDIT_NAMESPACE,
                    &audit.event_id,
                )?;
                if key != expected_key {
                    return Err(Error::config(
                        stage,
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

    if !required_record_ids.is_subset(&audited_record_ids)
        || !required_policy_ids.is_subset(&audited_policy_ids)
    {
        return Err(Error::config(
            stage,
            "control audit event does not cover every mutated record or policy",
        ));
    }
    Ok(())
}

/// Synthesizes canonical `MemoryStoreEvent`s for all non-derived JSON/blob mutations in `batch`,
/// and pins pre-image CAS for unfenced `DeleteJsonIfPresent` / `DeleteBlobIfPresent` mutations
/// when `batch.expected_generation.is_none()`.
pub(crate) fn append_governed_write_events_for_mutations(
    snap: &dyn StorageSnapshot,
    scope: &StoreEventScope,
    operation_name: &str,
    transaction_id: &str,
    timestamp_unix_secs: u64,
    batch: &mut WriteBatch,
) -> Result<()> {
    let graph_scopes = graph_transaction_scopes(snap, batch)?;
    let auto_fence_conditional_deletes = batch.expected_generation.is_none();
    let mut fenced_json = BTreeSet::<(String, String)>::new();
    let mut fenced_blob = BTreeSet::<(String, String)>::new();
    if auto_fence_conditional_deletes {
        for pre in &batch.preconditions {
            match pre {
                Precondition::JsonExact { namespace, key, .. }
                | Precondition::JsonAbsent { namespace, key } => {
                    fenced_json.insert((namespace.clone(), key.clone()));
                }
                Precondition::BlobExactSha256 { namespace, key, .. }
                | Precondition::BlobAbsent { namespace, key } => {
                    fenced_blob.insert((namespace.clone(), key.clone()));
                }
                Precondition::JsonPrefixCount { .. } => {}
            }
        }
    }
    let mut extra_preconditions = Vec::new();
    let mut emitted_delete_json = BTreeSet::<(String, String)>::new();
    let mut emitted_delete_blob = BTreeSet::<(String, String)>::new();
    let mut events = Vec::new();
    for mutation in &batch.mutations {
        match mutation {
            Mutation::PutJson {
                namespace,
                key,
                value,
            } => {
                if is_derived_transcript_query_namespace(namespace) {
                    continue;
                }
                let event_scope = graph_effect_event_scope(scope, namespace, key, &graph_scopes);
                let event_kind = governed_put_event_kind(namespace);
                let mut ev = MemoryStoreEvent::new(
                    next_event_id("gov-put"),
                    event_kind,
                    event_scope,
                    timestamp_unix_secs,
                )
                .with_plane(namespace)
                .with_record_key(key)
                .with_content_hash(stable_hash_json(value)?)
                .with_payload("operation", operation_name)
                .with_payload("transaction_id", transaction_id);
                if namespace == MEMORY_MUTATION_RECEIPT_NAMESPACE {
                    if let Ok(receipt) = bm_core::compact_runtime::json::from_value_ref::<
                        MemoryMutationReceipt,
                    >(value)
                    {
                        ev = ev.with_payload(
                            "mutation_operation_kind",
                            receipt.identity.operation_kind().canonical_key(),
                        );
                    }
                }
                events.push(Mutation::AppendEvent(ev));
            }
            Mutation::DeleteJson { namespace, key }
            | Mutation::DeleteJsonIfPresent { namespace, key } => {
                if is_derived_transcript_query_namespace(namespace) {
                    continue;
                }
                let is_conditional = matches!(mutation, Mutation::DeleteJsonIfPresent { .. });
                let before = snap.get_json(namespace, key)?;
                if is_conditional
                    && auto_fence_conditional_deletes
                    && fenced_json.insert((namespace.clone(), key.clone()))
                {
                    extra_preconditions.push(match &before {
                        Some(val) => Precondition::JsonExact {
                            namespace: namespace.clone(),
                            key: key.clone(),
                            expected: val.clone(),
                        },
                        None => Precondition::JsonAbsent {
                            namespace: namespace.clone(),
                            key: key.clone(),
                        },
                    });
                }
                let Some(before) = before else {
                    continue;
                };
                if !emitted_delete_json.insert((namespace.clone(), key.clone())) {
                    continue;
                }
                let event_scope = graph_effect_event_scope(scope, namespace, key, &graph_scopes);
                let del_kind = if namespace
                    == bm_core::memory::LONG_TERM_GOVERNANCE_POLICY_NAMESPACE
                    || namespace == crate::storage::schema::SUBJECT_AUTHORITY_NAMESPACE
                {
                    MemoryStoreEventKind::MemoryPolicy
                } else {
                    MemoryStoreEventKind::MemoryDelete
                };
                let ev = MemoryStoreEvent::new(
                    next_event_id("gov-del"),
                    del_kind,
                    event_scope,
                    timestamp_unix_secs,
                )
                .with_plane(namespace)
                .with_record_key(key)
                .with_content_hash(stable_hash_json(&before)?)
                .with_payload("operation", operation_name)
                .with_payload("transaction_id", transaction_id);
                events.push(Mutation::AppendEvent(ev));
            }
            Mutation::PutBlob {
                namespace,
                key,
                bytes,
            } => {
                let ev = MemoryStoreEvent::new(
                    next_event_id("gov-put-blob"),
                    MemoryStoreEventKind::MemoryWrite,
                    scope.clone(),
                    timestamp_unix_secs,
                )
                .with_plane(namespace)
                .with_record_key(key)
                .with_content_hash(stable_hash_bytes_hex(bytes))
                .with_payload("operation", operation_name)
                .with_payload("transaction_id", transaction_id);
                events.push(Mutation::AppendEvent(ev));
            }
            Mutation::DeleteBlob { namespace, key }
            | Mutation::DeleteBlobIfPresent { namespace, key } => {
                let is_conditional = matches!(mutation, Mutation::DeleteBlobIfPresent { .. });
                let before = snap.get_blob(namespace, key)?;
                if is_conditional
                    && auto_fence_conditional_deletes
                    && fenced_blob.insert((namespace.clone(), key.clone()))
                {
                    extra_preconditions.push(match &before {
                        Some(bytes) => Precondition::BlobExactSha256 {
                            namespace: namespace.clone(),
                            key: key.clone(),
                            expected_sha256: sha256_bytes(bytes),
                        },
                        None => Precondition::BlobAbsent {
                            namespace: namespace.clone(),
                            key: key.clone(),
                        },
                    });
                }
                let Some(before) = before else {
                    continue;
                };
                if !emitted_delete_blob.insert((namespace.clone(), key.clone())) {
                    continue;
                }
                let ev = MemoryStoreEvent::new(
                    next_event_id("gov-del-blob"),
                    MemoryStoreEventKind::MemoryDelete,
                    scope.clone(),
                    timestamp_unix_secs,
                )
                .with_plane(namespace)
                .with_record_key(key)
                .with_content_hash(stable_hash_bytes_hex(&before))
                .with_payload("operation", operation_name)
                .with_payload("transaction_id", transaction_id);
                events.push(Mutation::AppendEvent(ev));
            }
            Mutation::AppendEvent(_) | Mutation::DeleteEventIfPresent { .. } => {}
        }
    }
    batch.preconditions.extend(extra_preconditions);
    batch.mutations.extend(events);
    Ok(())
}

/// Preserves exact semantic event kinds (`MemoryPolicy`, `MemoryControl`, `MemoryWrite`)
/// rather than flattening policy and control-plane puts into `MemoryWrite`.
pub(super) fn governed_put_event_kind(namespace: &str) -> MemoryStoreEventKind {
    use crate::runtime::perception_store::{
        PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE, PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE,
        PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE, PERCEPTION_SOURCE_FENCE_NAMESPACE,
        PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE, PERCEPTION_TURN_TAINT_NAMESPACE,
    };
    use crate::runtime::recall_store::{
        RUNTIME_SKILL_RECORD_NAMESPACE, RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
    };
    use crate::storage::schema::{
        is_relationship_protected_namespace, is_soul_protected_namespace,
        SUBJECT_AUTHORITY_NAMESPACE,
    };
    use bm_core::memory::{
        LONG_TERM_CONTROL_AUDIT_NAMESPACE, LONG_TERM_CONTROL_REVISION_NAMESPACE,
        LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE, LONG_TERM_GOVERNANCE_POLICY_NAMESPACE,
        MEMORY_MUTATION_RECEIPT_NAMESPACE,
    };
    if matches!(
        namespace,
        LONG_TERM_GOVERNANCE_POLICY_NAMESPACE | SUBJECT_AUTHORITY_NAMESPACE
    ) {
        MemoryStoreEventKind::MemoryPolicy
    } else if matches!(
        namespace,
        LONG_TERM_CONTROL_REVISION_NAMESPACE
            | LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE
            | LONG_TERM_CONTROL_AUDIT_NAMESPACE
            | MEMORY_MUTATION_RECEIPT_NAMESPACE
            | RUNTIME_SKILL_RECORD_NAMESPACE
            | RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE
            | PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE
            | PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE
            | PERCEPTION_SOURCE_FENCE_NAMESPACE
            | PERCEPTION_TURN_TAINT_NAMESPACE
            | PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE
            | PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE
    ) || is_soul_protected_namespace(namespace)
        || is_relationship_protected_namespace(namespace)
    {
        MemoryStoreEventKind::MemoryControl
    } else {
        MemoryStoreEventKind::MemoryWrite
    }
}

/// Enforces PFI-2 intake authority & Soul turn admission on any settled transcript turn
/// written inside a governed mutation batch, pinning exact before-image CAS fences for
/// every consulted key (including keys mutated by the same batch and `turn_key` itself).
pub(super) fn validate_governed_turn_intakes_in_snapshot(
    snap: &dyn StorageSnapshot,
    batch: &mut WriteBatch,
    intake_proof: Option<&crate::runtime::procedural_store::selection::ProceduralIntakeProof>,
) -> Result<()> {
    use crate::storage::schema::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE;
    let mut after_turns = Vec::new();
    for m in &batch.mutations {
        if let Mutation::PutJson {
            namespace,
            key,
            value,
        } = m
        {
            if namespace == CONVERSATION_TRANSCRIPT_TURN_NAMESPACE {
                after_turns.push((key.clone(), value.clone()));
            }
        }
    }
    if after_turns.is_empty() {
        return Ok(());
    }
    let checks =
        crate::runtime::procedural_store::selection::validate_and_pin_new_intakes_in_snapshot(
            snap,
            &after_turns,
            intake_proof,
        )?;
    crate::runtime::governance_store::digest::merge_preconditions_with_stage(
        &mut batch.preconditions,
        checks,
        "procedural_selection_authority",
    )?;
    Ok(())
}
