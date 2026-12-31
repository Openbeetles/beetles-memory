//! Projected memory-graph and disclosed recall-manifest closure rebuilders.

use std::collections::{BTreeMap, BTreeSet};

use bm_core::memory::{
    build_memory_graph_persistence_plan, memory_graph_backlink_key,
    memory_graph_scope_manifest_key, EvidenceBacklink, GovernedEvidenceDocument,
    GovernedMemoryOwnerPlane, GovernedMemoryOwnerRef, MemoryGraphEdge, MemoryGraphNode,
    MemoryGraphNodeMembership, MemoryGraphOwnerBinding, MemoryGraphPersistencePlan,
    MemoryGraphScopeManifest, MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE,
    MEMORY_GRAPH_BACKLINK_NAMESPACE, MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE,
    MEMORY_GRAPH_EDGE_NAMESPACE, MEMORY_GRAPH_INDEX_NAMESPACE, MEMORY_GRAPH_MANIFEST_NAMESPACE,
    MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE, MEMORY_GRAPH_NODE_NAMESPACE,
    MEMORY_GRAPH_REVISION_NAMESPACE,
};
use bm_core::{Error, Result};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::runtime::recall_store::index::{
    decode_typed_recall_index, ActiveTaskRunByChatIndex, ContinuityCapsuleScopeIndex,
    ConversationRecallManifest, ConversationTranscriptAuxManifest, ConversationTranscriptPageIndex,
    RecallIndexAddress, RecallIndexAddressKind, TaskLearningByChatIndex,
    ACTIVE_TASK_RUN_BY_CHAT_INDEX_NAMESPACE, ARCHIVE_RECALL_ADDRESS_NAMESPACE,
    CONTINUITY_CAPSULE_SCOPE_INDEX_NAMESPACE, CONVERSATION_RECALL_MANIFEST_NAMESPACE,
    CONVERSATION_TRANSCRIPT_AUX_MANIFEST_NAMESPACE, CONVERSATION_TRANSCRIPT_PAGE_NAMESPACE,
    TASK_LEARNING_BY_CHAT_INDEX_NAMESPACE,
};
use crate::runtime::recall_store::index_archive::ArchiveRecallAddress;
use crate::runtime::recall_store::manifests::{
    RecallOwnerScopeBinding, GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE,
    RECALL_OWNER_SCOPE_BINDING_NAMESPACE,
};
use crate::storage::backend::StorageSnapshot;
use crate::storage::types::StoreSnapshot;

use super::closure_rebuild::{insert_json, ns_values};
use super::scope_ownership::{is_memory_graph_namespace, is_recall_manifest_namespace};

const EXPORT_STAGE: &str = "memory_space_export";

pub(crate) fn rebuild_projected_graph_closure(
    snapshot: &mut StoreSnapshot,
    memory_space_id: &str,
    mounted_subject_id: &str,
    retained_owners: &BTreeSet<GovernedMemoryOwnerRef>,
) -> Result<()> {
    if !snapshot.json.keys().any(|ns| is_memory_graph_namespace(ns)) {
        return Ok(());
    }
    let manifests: Vec<(String, MemoryGraphScopeManifest)> =
        ns_values::<MemoryGraphScopeManifest>(snapshot, MEMORY_GRAPH_MANIFEST_NAMESPACE)?;
    if manifests.len() != 1 {
        return Err(Error::config(
            EXPORT_STAGE,
            "projected graph closure requires exactly one scope manifest",
        ));
    }
    let (manifest_key, manifest) = &manifests[0];
    if manifest.memory_space_id != memory_space_id
        || manifest.mounted_subject_id != mounted_subject_id
        || *manifest_key != memory_graph_scope_manifest_key(memory_space_id, mounted_subject_id)
    {
        return Err(Error::config(
            EXPORT_STAGE,
            "projected graph scope manifest is outside exact archive scope",
        ));
    }
    let memberships: Vec<MemoryGraphNodeMembership> =
        ns_values::<MemoryGraphNodeMembership>(snapshot, MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE)?
            .into_iter()
            .map(|(_, v)| v)
            .filter(|m| retained_owners.contains(&m.owner_ref))
            .collect();
    if memberships.is_empty() {
        snapshot.json.retain(|ns, _| !is_memory_graph_namespace(ns));
        return Ok(());
    }
    let retained_nodes: BTreeSet<String> = memberships.iter().map(|m| m.node_id.clone()).collect();
    let nodes_by_id: BTreeMap<String, MemoryGraphNode> =
        ns_values::<MemoryGraphNode>(snapshot, MEMORY_GRAPH_NODE_NAMESPACE)?
            .into_iter()
            .map(|(_, n)| (n.node_id.clone(), n))
            .collect();
    let nodes: Vec<MemoryGraphNode> = retained_nodes
        .iter()
        .map(|id| {
            nodes_by_id.get(id).cloned().ok_or_else(|| {
                Error::config(EXPORT_STAGE, "retained graph node membership missing doc")
            })
        })
        .collect::<Result<_>>()?;
    let edges: Vec<MemoryGraphEdge> =
        ns_values::<MemoryGraphEdge>(snapshot, MEMORY_GRAPH_EDGE_NAMESPACE)?
            .into_iter()
            .map(|(_, e)| e)
            .filter(|e| {
                retained_nodes.contains(&e.from_node_id) && retained_nodes.contains(&e.to_node_id)
            })
            .collect();
    let req_backlinks: BTreeSet<String> = nodes
        .iter()
        .flat_map(|n| n.evidence_refs.iter().cloned())
        .chain(edges.iter().flat_map(|e| e.evidence_refs.iter().cloned()))
        .collect();
    let bl_map: BTreeMap<String, EvidenceBacklink> =
        ns_values::<EvidenceBacklink>(snapshot, MEMORY_GRAPH_BACKLINK_NAMESPACE)?
            .into_iter()
            .map(|(_, b)| (b.source_id.clone(), b))
            .collect();
    let backlinks: Vec<EvidenceBacklink> = req_backlinks
        .iter()
        .map(|id| {
            bl_map.get(id).cloned().ok_or_else(|| {
                Error::config(EXPORT_STAGE, "retained graph evidence missing backlink")
            })
        })
        .collect::<Result<_>>()?;
    let mut ev_revs = BTreeMap::<GovernedMemoryOwnerRef, u64>::new();
    for (_, d) in
        ns_values::<GovernedEvidenceDocument>(snapshot, GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE)?
    {
        let owner_ref =
            GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::EvidenceDocument, d.document_id);
        if ev_revs.insert(owner_ref, d.owner_revision).is_some() {
            return Err(Error::config(
                EXPORT_STAGE,
                "duplicate governed evidence document owner in projected graph closure",
            ));
        }
    }
    let owner_bindings: Vec<MemoryGraphOwnerBinding> = memberships
        .iter()
        .map(|m| {
            let rev = ev_revs.get(&m.owner_ref).copied().ok_or_else(|| {
                Error::config(EXPORT_STAGE, "retained graph membership owner missing")
            })?;
            Ok(MemoryGraphOwnerBinding {
                node_id: m.node_id.clone(),
                owner_ref: m.owner_ref.clone(),
                owner_revision: rev,
                visible: true,
            })
        })
        .collect::<Result<_>>()?;
    let plan: MemoryGraphPersistencePlan = build_memory_graph_persistence_plan(
        memory_space_id.to_string(),
        mounted_subject_id.to_string(),
        manifest.manifest_generation,
        nodes.clone(),
        edges.clone(),
        backlinks.clone(),
        owner_bindings,
    );
    if !plan.accepted {
        return Err(Error::config(
            EXPORT_STAGE,
            format!(
                "projected graph closure rebuild failed: {}",
                plan.failures.join(",")
            ),
        ));
    }
    snapshot.json.retain(|ns, _| !is_memory_graph_namespace(ns));
    let n_map: BTreeMap<_, _> = plan
        .node_memberships
        .iter()
        .map(|m| (m.node_id.as_str(), m))
        .collect();
    let e_map: BTreeMap<_, _> = plan
        .edge_memberships
        .iter()
        .map(|m| (m.edge_id.as_str(), m))
        .collect();
    let b_map: BTreeMap<_, _> = plan
        .backlink_memberships
        .iter()
        .map(|m| (m.backlink_key.as_str(), m))
        .collect();
    for node in nodes {
        let doc_key = n_map
            .get(node.node_id.as_str())
            .ok_or_else(|| Error::config(EXPORT_STAGE, "rebuilt graph node membership missing"))?
            .document_key
            .clone();
        insert_json(snapshot, MEMORY_GRAPH_NODE_NAMESPACE, doc_key, node)?;
    }
    for edge in edges {
        let doc_key = e_map
            .get(edge.edge_id.as_str())
            .ok_or_else(|| Error::config(EXPORT_STAGE, "rebuilt graph edge membership missing"))?
            .document_key
            .clone();
        insert_json(snapshot, MEMORY_GRAPH_EDGE_NAMESPACE, doc_key, edge)?;
    }
    for bl in backlinks {
        let k = memory_graph_backlink_key(&bl.source_kind, &bl.source_id);
        let doc_key = b_map
            .get(k.as_str())
            .ok_or_else(|| {
                Error::config(EXPORT_STAGE, "rebuilt graph backlink membership missing")
            })?
            .document_key
            .clone();
        insert_json(snapshot, MEMORY_GRAPH_BACKLINK_NAMESPACE, doc_key, bl)?;
    }
    for m in plan.node_memberships {
        insert_json(
            snapshot,
            MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE,
            m.membership_key.clone(),
            m,
        )?;
    }
    for m in plan.edge_memberships {
        insert_json(
            snapshot,
            MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE,
            m.membership_key.clone(),
            m,
        )?;
    }
    for m in plan.backlink_memberships {
        insert_json(
            snapshot,
            MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE,
            m.membership_key.clone(),
            m,
        )?;
    }
    for idx in plan.recall_indexes {
        insert_json(
            snapshot,
            MEMORY_GRAPH_INDEX_NAMESPACE,
            idx.index_key.clone(),
            idx,
        )?;
    }
    let rev = plan
        .revision
        .ok_or_else(|| Error::config(EXPORT_STAGE, "rebuilt graph revision missing"))?;
    insert_json(
        snapshot,
        MEMORY_GRAPH_REVISION_NAMESPACE,
        rev.revision_key.clone(),
        rev,
    )?;
    let sm = plan
        .scope_manifest
        .ok_or_else(|| Error::config(EXPORT_STAGE, "rebuilt graph manifest missing"))?;
    let mk = memory_graph_scope_manifest_key(&sm.memory_space_id, &sm.mounted_subject_id);
    insert_json(snapshot, MEMORY_GRAPH_MANIFEST_NAMESPACE, mk, sm)?;
    Ok(())
}

pub(crate) fn rebuild_disclosed_recall_manifest_closure(
    snapshot: &mut StoreSnapshot,
) -> Result<()> {
    rebuild_disclosed_recall_manifest_closure_with_blob_fallback(snapshot, None)
}

pub(crate) fn rebuild_disclosed_recall_manifest_closure_with_blob_fallback(
    snapshot: &mut StoreSnapshot,
    blob_fallback: Option<(&dyn StorageSnapshot, &BTreeSet<(String, String)>)>,
) -> Result<()> {
    let json_view = snapshot.json.clone();
    let blob_view = snapshot.blobs.clone();
    let read_blob = |ns: &str, key: &str| -> Result<Option<Vec<u8>>> {
        if let Some(bytes) = blob_view.get(ns).and_then(|m| m.get(key)) {
            return Ok(Some(bytes.clone()));
        }
        if let Some((fallback, allowed)) = blob_fallback {
            if allowed.contains(&(ns.to_string(), key.to_string())) {
                return fallback.get_blob(ns, key);
            }
        }
        Ok(None)
    };
    let filter_entries = |entries: &[RecallIndexAddress]| -> Result<Vec<RecallIndexAddress>> {
        let mut out = Vec::with_capacity(entries.len());
        for entry in entries {
            let rebuilt = match entry.kind {
                RecallIndexAddressKind::Json => json_view
                    .get(&entry.namespace)
                    .and_then(|m| m.get(&entry.key))
                    .map(|v| {
                        RecallIndexAddress::json(
                            &entry.namespace,
                            &entry.key,
                            entry.revision,
                            entry.updated_at,
                            v,
                        )
                    })
                    .transpose()?,
                RecallIndexAddressKind::Blob => read_blob(&entry.namespace, &entry.key)?
                    .map(|b| {
                        RecallIndexAddress::blob(
                            &entry.namespace,
                            &entry.key,
                            entry.revision,
                            entry.updated_at,
                            &b,
                        )
                    })
                    .transpose()?,
            };
            if let Some(res) = rebuilt {
                out.push(res);
            }
        }
        Ok(out)
    };
    fn enc(v: &impl serde::Serialize) -> Result<Value> {
        bm_core::compact_runtime::json::to_value(v)
            .map_err(|e| Error::config(EXPORT_STAGE, e.to_string()))
    }
    let mut drop_archive = Vec::new();
    for (ns, map) in &mut snapshot.json {
        if !is_recall_manifest_namespace(ns) {
            continue;
        }
        for (k, v) in map.iter_mut() {
            let next: Option<Value> = match ns.as_str() {
                CONVERSATION_RECALL_MANIFEST_NAMESPACE => {
                    let m = decode_typed_recall_index::<ConversationRecallManifest>(k, v.clone())?;
                    Some(enc(&ConversationRecallManifest::build(
                        m.revision,
                        &m.memory_space_id,
                        &m.mounted_subject_id,
                        &m.channel_id,
                        &m.conversation_id,
                        m.turn_count,
                        m.last_sequence,
                    )?)?)
                }
                CONVERSATION_TRANSCRIPT_PAGE_NAMESPACE => {
                    let m =
                        decode_typed_recall_index::<ConversationTranscriptPageIndex>(k, v.clone())?;
                    Some(enc(&ConversationTranscriptPageIndex::build(
                        m.revision,
                        &m.memory_space_id,
                        &m.mounted_subject_id,
                        &m.channel_id,
                        &m.conversation_id,
                        &m.page_id,
                        filter_entries(&m.entries)?,
                    )?)?)
                }
                CONVERSATION_TRANSCRIPT_AUX_MANIFEST_NAMESPACE => {
                    let m = decode_typed_recall_index::<ConversationTranscriptAuxManifest>(
                        k,
                        v.clone(),
                    )?;
                    Some(enc(&ConversationTranscriptAuxManifest::build(
                        m.revision,
                        &m.memory_space_id,
                        &m.mounted_subject_id,
                        &m.channel_id,
                        &m.conversation_id,
                        &m.turn_id,
                        filter_entries(&m.entries)?,
                    )?)?)
                }
                ARCHIVE_RECALL_ADDRESS_NAMESPACE => {
                    let m = decode_typed_recall_index::<ArchiveRecallAddress>(k, v.clone())?;
                    let visible = filter_entries(&m.entries)?;
                    if visible.is_empty() {
                        drop_archive.push(k.clone());
                        None
                    } else {
                        Some(enc(&m.with_entries(m.revision, visible)?)?)
                    }
                }
                CONTINUITY_CAPSULE_SCOPE_INDEX_NAMESPACE => {
                    let m = decode_typed_recall_index::<ContinuityCapsuleScopeIndex>(k, v.clone())?;
                    Some(enc(&ContinuityCapsuleScopeIndex::build(
                        m.revision,
                        &m.memory_space_id,
                        &m.mounted_subject_id,
                        &m.scope_kind,
                        &m.scope_id,
                        filter_entries(&m.entries)?,
                    )?)?)
                }
                ACTIVE_TASK_RUN_BY_CHAT_INDEX_NAMESPACE => {
                    let m = decode_typed_recall_index::<ActiveTaskRunByChatIndex>(k, v.clone())?;
                    Some(enc(&ActiveTaskRunByChatIndex::build(
                        m.revision,
                        &m.memory_space_id,
                        &m.channel_id,
                        &m.chat_id,
                        filter_entries(&m.entries)?,
                    )?)?)
                }
                TASK_LEARNING_BY_CHAT_INDEX_NAMESPACE => {
                    let m = decode_typed_recall_index::<TaskLearningByChatIndex>(k, v.clone())?;
                    Some(enc(&TaskLearningByChatIndex::build(
                        m.revision,
                        &m.memory_space_id,
                        &m.channel_id,
                        &m.chat_id,
                        filter_entries(&m.entries)?,
                    )?)?)
                }
                _ => None,
            };
            if let Some(updated) = next {
                *v = updated;
            }
        }
    }
    if let Some(map) = snapshot.json.get_mut(ARCHIVE_RECALL_ADDRESS_NAMESPACE) {
        for k in drop_archive {
            map.remove(&k);
        }
        if map.is_empty() {
            snapshot.json.remove(ARCHIVE_RECALL_ADDRESS_NAMESPACE);
        }
    }
    let mut drop_bindings = Vec::new();
    if let Some(map) = snapshot.json.get_mut(RECALL_OWNER_SCOPE_BINDING_NAMESPACE) {
        for (k, v) in map.iter_mut() {
            let b: RecallOwnerScopeBinding = bm_core::compact_runtime::json::from_value_ref(v)
                .map_err(|e| Error::config(EXPORT_STAGE, e.to_string()))?;
            b.validate()?;
            let bytes = match b.owner_kind.as_str() {
                "json" => json_view
                    .get(&b.owner_namespace)
                    .and_then(|m| m.get(&b.owner_key))
                    .map(bm_core::compact_runtime::json::to_vec)
                    .transpose()
                    .map_err(|e| Error::config(EXPORT_STAGE, e.to_string()))?,
                "blob" => read_blob(&b.owner_namespace, &b.owner_key)?,
                _ => return Err(Error::config(EXPORT_STAGE, "unknown recall owner kind")),
            };
            let Some(bytes) = bytes else {
                drop_bindings.push(k.clone());
                continue;
            };
            let rebuilt = RecallOwnerScopeBinding::build(
                &b.memory_space_id,
                &b.mounted_subject_id,
                &b.owner_kind,
                &b.owner_namespace,
                &b.owner_key,
                &format!("sha256:{:x}", Sha256::digest(bytes)),
            )?;
            *v = enc(&rebuilt)?;
        }
        for k in drop_bindings {
            map.remove(&k);
        }
        if map.is_empty() {
            snapshot.json.remove(RECALL_OWNER_SCOPE_BINDING_NAMESPACE);
        }
    }
    Ok(())
}
