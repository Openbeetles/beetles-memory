//! Memory Graph & Memory Facet post-image closure validation and transcript withdrawal discovery.

use std::collections::{BTreeMap, BTreeSet};

use bm_core::compact_runtime::CompactBTreeExt;
use bm_core::memory::{
    governed_memory_recall_candidate_id, long_term_version_material_key,
    long_term_version_scope_manifest_key, memory_graph_recall_index_key, memory_graph_scope_digest,
    memory_graph_scope_manifest_key, select_long_term_version_current,
    validate_memory_graph_scope_manifest, ConversationKey, GovernedMemoryOwnerRef,
    LongTermMemoryEntry, LongTermMemoryHeadManifest, LongTermMemoryVersionHeadBinding,
    LongTermMemoryVersionMaterial, LongTermMemoryVersionScopeManifest, MemoryGraphScopeManifest,
    TranscriptRedactionState, TranscriptTurnHeader, MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE,
    MEMORY_GRAPH_BACKLINK_NAMESPACE, MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE,
    MEMORY_GRAPH_EDGE_NAMESPACE, MEMORY_GRAPH_INDEX_NAMESPACE, MEMORY_GRAPH_MANIFEST_NAMESPACE,
    MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE, MEMORY_GRAPH_NODE_NAMESPACE,
    MEMORY_GRAPH_REVISION_NAMESPACE,
};
use bm_core::{Error, Result};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::Value;

use crate::storage::backend::StorageSnapshot;
use crate::storage::config::budget_error;
use crate::storage::types::{Mutation, Precondition, StoreEventScope, WriteBatch};

use super::context::validate_long_term_scope_root_shape;
use super::{
    LONG_TERM_HEAD_MANIFEST_NAMESPACE, LONG_TERM_VERSION_MATERIAL_NAMESPACE,
    LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE,
};

pub(crate) const GRAPH_NAMESPACES: &[&str] = &[
    MEMORY_GRAPH_MANIFEST_NAMESPACE,
    MEMORY_GRAPH_REVISION_NAMESPACE,
    MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE,
    MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE,
    MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE,
    MEMORY_GRAPH_INDEX_NAMESPACE,
    MEMORY_GRAPH_NODE_NAMESPACE,
    MEMORY_GRAPH_EDGE_NAMESPACE,
    MEMORY_GRAPH_BACKLINK_NAMESPACE,
];

pub(crate) fn is_graph_namespace(namespace: &str) -> bool {
    GRAPH_NAMESPACES.contains(&namespace)
}

pub(crate) fn graph_effect_event_scope(
    batch_scope: &StoreEventScope,
    namespace: &str,
    key: &str,
    graph_scopes: &[(String, String, String)],
) -> StoreEventScope {
    if !is_graph_namespace(namespace) {
        return batch_scope.clone();
    }
    graph_scopes
        .iter()
        .find(|(_, _, scope_digest)| key.starts_with(&format!("scope:{scope_digest}:doc:")))
        .map(|(_, mounted_subject_id, _)| {
            batch_scope.clone().with_subject(mounted_subject_id.clone())
        })
        .unwrap_or_else(|| batch_scope.clone())
}

/// Extracts all `(memory_space_id, mounted_subject_id, scope_digest)` tuples touched by graph
/// manifest mutations in `batch`.
pub(crate) fn graph_transaction_scopes(
    snap: &dyn StorageSnapshot,
    batch: &WriteBatch,
) -> Result<Vec<(String, String, String)>> {
    let mut scopes = BTreeSet::new();
    for m in &batch.mutations {
        let (ns, key, after_val) = match m {
            Mutation::PutJson {
                namespace,
                key,
                value,
            } => (namespace.as_str(), key.as_str(), Some(value)),
            Mutation::DeleteJson { namespace, key }
            | Mutation::DeleteJsonIfPresent { namespace, key } => {
                (namespace.as_str(), key.as_str(), None)
            }
            _ => continue,
        };
        if ns != MEMORY_GRAPH_MANIFEST_NAMESPACE {
            continue;
        }
        let raw = match after_val {
            Some(v) => v.clone(),
            None => match snap.get_json(ns, key)? {
                Some(v) => v,
                None => continue,
            },
        };
        let manifest: MemoryGraphScopeManifest = bm_core::compact_runtime::json::from_value(raw)
            .map_err(|e| Error::config("memory_graph_scope", e.to_string()))?;
        scopes.insert((
            manifest.memory_space_id.clone(),
            manifest.mounted_subject_id.clone(),
            memory_graph_scope_digest(&manifest.memory_space_id, &manifest.mounted_subject_id),
        ));
    }
    Ok(scopes.into_iter().collect())
}

/// Validates complete Memory Graph post-image closure for every graph scope touched by `batch`,
/// honoring `graph_repair_authorized` (`allow_missing_before_owners`).
pub(crate) fn validate_graph_manifest_closure_with_repair_in_batch(
    snap: &dyn StorageSnapshot,
    memory_space_id: &str,
    batch: &mut WriteBatch,
    graph_repair_authorized: bool,
) -> Result<()> {
    super::graph_post_image::validate_governed_graph_post_image_in_batch(
        snap,
        memory_space_id,
        batch,
        graph_repair_authorized,
    )
}

/// Discovers long-term memory entries referencing any withdrawn turn key inside `snap`,
/// fencing the scope root via `preconditions`.
pub(crate) fn withdrawal_facts_in_snapshot(
    snap: &dyn StorageSnapshot,
    space: &str,
    turns: &BTreeSet<String>,
    purged: &BTreeSet<String>,
    limit: usize,
    preconditions: &mut Vec<Precondition>,
) -> Result<Vec<LongTermMemoryEntry>> {
    let key = long_term_version_scope_manifest_key(space, space)?;
    let raw = snap.get_json(LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE, &key)?;
    preconditions.push(match raw.clone() {
        Some(expected) => Precondition::JsonExact {
            namespace: LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE.to_string(),
            key: key.clone(),
            expected,
        },
        None => Precondition::JsonAbsent {
            namespace: LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE.to_string(),
            key: key.clone(),
        },
    });
    let Some(raw) = raw else {
        return Ok(Vec::new());
    };
    let root: LongTermMemoryVersionScopeManifest = bm_core::compact_runtime::json::from_value(raw)
        .map_err(|e| Error::config("long_term_storage_scope", e.to_string()))?;
    validate_long_term_scope_root_shape(&root, &key, space, space)?;

    let mut matches = Vec::new();
    for binding in root.head_bindings {
        let head_val = snap
            .get_json(
                LONG_TERM_HEAD_MANIFEST_NAMESPACE,
                &binding.head_physical_key,
            )?
            .ok_or_else(|| Error::config_code("long_term_storage_scope", "missing_dependency"))?;
        let head: LongTermMemoryHeadManifest = bm_core::compact_runtime::json::from_value(head_val)
            .map_err(|e| Error::config("long_term_storage_scope", e.to_string()))?;
        if head.memory_space_id != space
            || head.factual_owner_id != space
            || LongTermMemoryVersionHeadBinding::from_head(&head)? != binding
        {
            return Err(Error::config_code(
                "long_term_storage_scope",
                "invalid_binding",
            ));
        }
        if head.terminal_transition_ref.is_none() && !purged.contains(&head.owner_ref.owner_id) {
            let mat_key = long_term_version_material_key(
                space,
                space,
                &head.owner_ref,
                head.current_revision,
            )?;
            let mat_val = snap
                .get_json(LONG_TERM_VERSION_MATERIAL_NAMESPACE, &mat_key)?
                .ok_or_else(|| {
                    Error::config_code("long_term_storage_scope", "missing_dependency")
                })?;
            let material: LongTermMemoryVersionMaterial =
                bm_core::compact_runtime::json::from_value(mat_val)
                    .map_err(|e| Error::config("long_term_storage_scope", e.to_string()))?;
            let entry = select_long_term_version_current(&head, &[material], &[], 1, &[])?
                .material
                .to_current_projection()?;
            for source in &entry.transcript_sources {
                let subject = source.subject_id.as_deref().ok_or_else(|| {
                    Error::config_code("long_term_source_closure", "missing_subject")
                })?;
                let conversation = ConversationKey::new(
                    &source.memory_space_id,
                    &source.channel_id,
                    &source.conversation_id,
                )?;
                if turns.contains(&TranscriptTurnHeader::storage_key_for(
                    &conversation,
                    subject,
                    &source.turn_id,
                )) {
                    if matches.len() >= limit {
                        return Err(Error::config(
                            "transcript_factual_source_budget",
                            "factual owner withdrawal exceeds the pinned join budget",
                        ));
                    }
                    matches.push(entry);
                    break;
                }
            }
        }
    }
    Ok(matches)
}

/// Discovers graph scope manifests whose recall index declarations reference any of `owners`.
pub(crate) fn withdrawal_graph_manifests_in_snapshot<'a>(
    snap: &dyn StorageSnapshot,
    space: &str,
    owners: impl Iterator<Item = &'a GovernedMemoryOwnerRef>,
    limit: usize,
) -> Result<Vec<MemoryGraphScopeManifest>> {
    let candidates: Vec<String> = owners.map(governed_memory_recall_candidate_id).collect();
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    let mut manifests = Vec::new();
    let mut after: Option<String> = None;
    loop {
        let keys = snap.list_json_keys_prefix_window(
            MEMORY_GRAPH_MANIFEST_NAMESPACE,
            "",
            after.as_deref(),
            64,
        )?;
        let Some(last) = keys.last().cloned() else {
            break;
        };
        for key in keys {
            let value = snap
                .get_json(MEMORY_GRAPH_MANIFEST_NAMESPACE, &key)?
                .ok_or_else(|| Error::config_code("graph_withdrawal", "missing_manifest"))?;
            let manifest: MemoryGraphScopeManifest =
                bm_core::compact_runtime::json::from_value(value)
                    .map_err(|e| Error::config("graph_withdrawal", e.to_string()))?;
            if memory_graph_scope_manifest_key(
                &manifest.memory_space_id,
                &manifest.mounted_subject_id,
            ) != key
                || !validate_memory_graph_scope_manifest(&manifest).verified
            {
                return Err(Error::config_code("graph_withdrawal", "invalid_manifest"));
            }
            if manifest.memory_space_id != space {
                continue;
            }
            let declared = manifest
                .recall_indexes
                .iter()
                .map(|d| d.storage_key.as_str())
                .collect_btree_set();
            let affected = candidates.iter().any(|id| {
                declared.contains(
                    memory_graph_recall_index_key(space, &manifest.mounted_subject_id, id).as_str(),
                )
            });
            if affected {
                if manifests.len() >= limit {
                    return Err(budget_error(
                        "affected graph scopes exceed withdrawal budget",
                    ));
                }
                manifests.push(manifest);
            }
        }
        after = Some(last);
    }
    Ok(manifests)
}

pub(crate) fn withdraws_source(value: &Value) -> bool {
    TranscriptTurnHeader::deserialize(value).is_ok_and(|header| {
        header.turn_phase.is_settled()
            && header.redaction_state != TranscriptRedactionState::RawAvailable
    })
}

pub(super) fn build_batch_overlay(batch: &WriteBatch) -> BTreeMap<(String, String), Option<Value>> {
    let mut overlay = BTreeMap::new();
    for m in &batch.mutations {
        match m {
            Mutation::PutJson {
                namespace,
                key,
                value,
            } => {
                overlay.insert((namespace.clone(), key.clone()), Some(value.clone()));
            }
            Mutation::DeleteJson { namespace, key }
            | Mutation::DeleteJsonIfPresent { namespace, key } => {
                overlay.insert((namespace.clone(), key.clone()), None);
            }
            _ => {}
        }
    }
    overlay
}

pub(super) fn batch_keys_in_ns(batch: &WriteBatch, target_ns: &str) -> BTreeSet<String> {
    let mut keys = BTreeSet::new();
    for m in &batch.mutations {
        match m {
            Mutation::PutJson { namespace, key, .. }
            | Mutation::DeleteJson { namespace, key }
            | Mutation::DeleteJsonIfPresent { namespace, key }
                if namespace == target_ns =>
            {
                keys.insert(key.clone());
            }
            _ => {}
        }
    }
    keys
}

pub(super) fn load_before<T: DeserializeOwned>(
    snap: &dyn StorageSnapshot,
    ns: &str,
    key: &str,
    stage: &'static str,
) -> Result<Option<T>> {
    snap.get_json(ns, key)?
        .map(|v| {
            bm_core::compact_runtime::json::from_value(v)
                .map_err(|e| Error::config(stage, e.to_string()))
        })
        .transpose()
}

pub(super) fn load_after_raw(
    snap: &dyn StorageSnapshot,
    overlay: &BTreeMap<(String, String), Option<Value>>,
    ns: &str,
    key: &str,
) -> Result<Option<Value>> {
    if let Some(entry) = overlay.get(&(ns.to_string(), key.to_string())) {
        return Ok(entry.clone());
    }
    snap.get_json(ns, key)
}

pub(super) fn load_after<T: DeserializeOwned>(
    snap: &dyn StorageSnapshot,
    overlay: &BTreeMap<(String, String), Option<Value>>,
    ns: &str,
    key: &str,
    stage: &'static str,
) -> Result<Option<T>> {
    load_after_raw(snap, overlay, ns, key)?
        .map(|v| {
            bm_core::compact_runtime::json::from_value(v)
                .map_err(|e| Error::config(stage, e.to_string()))
        })
        .transpose()
}

pub(super) fn governed_image<T: DeserializeOwned>(
    snap: &dyn StorageSnapshot,
    overlay: &BTreeMap<(String, String), Option<Value>>,
    namespace: &str,
    key: &str,
    stage: &'static str,
    read_keys: &mut BTreeSet<(String, String)>,
) -> Result<bm_core::memory::GovernedDocumentImage<T>> {
    read_keys.insert((namespace.to_string(), key.to_string()));
    Ok(bm_core::memory::GovernedDocumentImage {
        physical_key: key.to_string(),
        before: load_before(snap, namespace, key, stage)?,
        after: load_after(snap, overlay, namespace, key, stage)?,
    })
}

pub(super) fn try_untouched_evidence_owner(
    ev_manifest: &bm_core::memory::GovernedDocumentImage<
        super::manifests::GovernedEvidenceSourceClaimManifest,
    >,
    memory_space_id: &str,
    subject_id: &str,
    owner_ref: &GovernedMemoryOwnerRef,
    key: &str,
) -> Option<bm_core::memory::MemoryGraphUntouchedEvidenceOwner> {
    let (Some(bm), Some(am)) = (ev_manifest.before.as_ref(), ev_manifest.after.as_ref()) else {
        return None;
    };
    if bm.memory_space_id != memory_space_id
        || bm.mounted_subject_id != subject_id
        || am.memory_space_id != memory_space_id
        || am.mounted_subject_id != subject_id
    {
        return None;
    }
    let (Some(bb), Some(ab)) = (bm.binding_for_owner(key), am.binding_for_owner(key)) else {
        return None;
    };
    if bb == ab && bb.document_id == owner_ref.owner_id && bb.validate().is_ok() {
        Some(bm_core::memory::MemoryGraphUntouchedEvidenceOwner {
            owner_ref: owner_ref.clone(),
            owner_revision: bb.owner_revision,
            projection_visible: bb.privacy.projection_content_allowed(),
        })
    } else {
        None
    }
}

pub(super) fn scoped_graph_after_keys(
    snap: &dyn StorageSnapshot,
    overlay: &BTreeMap<(String, String), Option<Value>>,
    namespace: &str,
    scope_digest: &str,
) -> Result<BTreeSet<String>> {
    let prefix = format!("scope:{scope_digest}:doc:");
    let mut keys = BTreeSet::new();
    let mut after: Option<String> = None;
    loop {
        let page = snap.list_json_keys_prefix_window(namespace, &prefix, after.as_deref(), 256)?;
        if page.is_empty() {
            break;
        }
        after = page.last().cloned();
        keys.extend(page);
    }
    for ((ns, k), val) in overlay {
        if ns == namespace && k.starts_with(&prefix) {
            if val.is_some() {
                keys.insert(k.clone());
            } else {
                keys.remove(k);
            }
        }
    }
    Ok(keys)
}

pub(super) fn batch_graph_scope_keys(
    batch: &WriteBatch,
    namespace: &str,
    scope_digest: &str,
) -> BTreeSet<String> {
    let prefix = format!("scope:{scope_digest}:doc:");
    batch_keys_in_ns(batch, namespace)
        .into_iter()
        .filter(|k| k.starts_with(&prefix))
        .collect()
}

pub(super) fn pin_graph_read_keys(
    snap: &dyn StorageSnapshot,
    batch: &mut WriteBatch,
    read_keys: BTreeSet<(String, String)>,
    stage: &'static str,
) -> Result<()> {
    let mut checks = Vec::with_capacity(read_keys.len());
    for (ns, key) in read_keys {
        checks.push(match snap.get_json(&ns, &key)? {
            Some(expected) => Precondition::JsonExact {
                namespace: ns,
                key,
                expected,
            },
            None => Precondition::JsonAbsent { namespace: ns, key },
        });
    }
    crate::runtime::governance_store::digest::merge_preconditions_with_stage(
        &mut batch.preconditions,
        checks,
        stage,
    )
}

pub(super) fn ensure_post_image_validation(
    stage: &'static str,
    result: bm_core::memory::GovernedPostImageValidation,
) -> Result<()> {
    if result.accepted {
        return Ok(());
    }
    let detail = result.failures.join("; ");
    Err(Error::config(
        stage,
        if detail.is_empty() {
            "governed memory graph post-image validation failed".to_string()
        } else {
            detail
        },
    ))
}

pub(super) fn resolve_ltm_current_material(
    snap: &dyn StorageSnapshot,
    overlay: Option<&BTreeMap<(String, String), Option<Value>>>,
    space: &str,
    owner: &GovernedMemoryOwnerRef,
    stage: &'static str,
    read_keys: &mut BTreeSet<(String, String)>,
) -> Result<(String, Option<LongTermMemoryVersionMaterial>)> {
    let head_key = bm_core::memory::long_term_version_head_key(space, space, owner)?;
    read_keys.insert((
        super::LONG_TERM_HEAD_MANIFEST_NAMESPACE.to_string(),
        head_key.clone(),
    ));
    let head: Option<LongTermMemoryHeadManifest> = match overlay {
        Some(ov) => load_after(
            snap,
            ov,
            super::LONG_TERM_HEAD_MANIFEST_NAMESPACE,
            &head_key,
            stage,
        )?,
        None => load_before(
            snap,
            super::LONG_TERM_HEAD_MANIFEST_NAMESPACE,
            &head_key,
            stage,
        )?,
    };
    let Some(head) = head else {
        return Ok((String::new(), None));
    };
    if head.terminal_transition_ref.is_some() {
        return Ok((String::new(), None));
    }
    let mat_key = long_term_version_material_key(space, space, owner, head.current_revision)?;
    read_keys.insert((
        super::LONG_TERM_VERSION_MATERIAL_NAMESPACE.to_string(),
        mat_key.clone(),
    ));
    let mat: Option<LongTermMemoryVersionMaterial> = match overlay {
        Some(ov) => load_after(
            snap,
            ov,
            super::LONG_TERM_VERSION_MATERIAL_NAMESPACE,
            &mat_key,
            stage,
        )?,
        None => load_before(
            snap,
            super::LONG_TERM_VERSION_MATERIAL_NAMESPACE,
            &mat_key,
            stage,
        )?,
    };
    if mat.is_none() {
        return Err(Error::config(
            stage,
            "active long-term head manifest is missing its current version material",
        ));
    }
    Ok((mat_key, mat))
}

pub(super) fn resolve_ltm_material_image(
    snap: &dyn StorageSnapshot,
    overlay: &BTreeMap<(String, String), Option<Value>>,
    space: &str,
    owner: &GovernedMemoryOwnerRef,
    stage: &'static str,
    read_keys: &mut BTreeSet<(String, String)>,
) -> Result<bm_core::memory::LongTermMemoryVersionMaterialImage> {
    let (before_key, before) =
        resolve_ltm_current_material(snap, None, space, owner, stage, read_keys)?;
    let (after_key, after) =
        resolve_ltm_current_material(snap, Some(overlay), space, owner, stage, read_keys)?;
    Ok(bm_core::memory::LongTermMemoryVersionMaterialImage {
        before_physical_key: (!before_key.is_empty()).then_some(before_key),
        before,
        after_physical_key: (!after_key.is_empty()).then_some(after_key),
        after,
    })
}

pub(super) fn verify_graph_mutations_covered(
    batch: &WriteBatch,
    manifest_keys: &BTreeSet<String>,
    validated_scope_digests: &BTreeSet<String>,
    stage: &'static str,
) -> Result<()> {
    for m in &batch.mutations {
        let (ns, key) = match m {
            Mutation::PutJson { namespace, key, .. }
            | Mutation::DeleteJson { namespace, key }
            | Mutation::DeleteJsonIfPresent { namespace, key }
                if is_graph_namespace(namespace) =>
            {
                (namespace.as_str(), key.as_str())
            }
            _ => continue,
        };
        let covered = if ns == MEMORY_GRAPH_MANIFEST_NAMESPACE {
            manifest_keys.contains(key)
        } else {
            validated_scope_digests
                .iter()
                .any(|d| key.starts_with(&format!("scope:{d}:doc:")))
        };
        if !covered {
            return Err(Error::config(
                stage,
                "graph mutation targets an unvalidated or non-canonical scope",
            ));
        }
    }
    Ok(())
}
