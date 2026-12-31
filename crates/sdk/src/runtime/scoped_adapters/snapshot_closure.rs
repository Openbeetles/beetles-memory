//! Complete snapshot structural closure and byte-budget validation for
//! `ScopedStoragePlatform::{export_store_snapshot, import_store_snapshot}`.

use std::collections::{BTreeMap, BTreeSet};

use bm_core::memory::{
    long_term_version_head_key, long_term_version_material_key,
    long_term_version_scope_manifest_key, memory_graph_backlink_key,
    memory_graph_scope_manifest_key, memory_graph_scope_revision_key,
    scoped_long_term_control_storage_key, validate_memory_graph_physical_chain,
    validate_memory_graph_revision_doc, validate_memory_graph_scope_manifest, EvidenceBacklink,
    LongTermControlOperation, LongTermMemoryControlRevision, LongTermMemoryHeadManifest,
    LongTermMemoryTombstone, LongTermMemoryVersionMaterial, LongTermMemoryVersionScopeManifest,
    MemoryGraphBacklinkMembership, MemoryGraphEdge, MemoryGraphEdgeMembership, MemoryGraphNode,
    MemoryGraphNodeMembership, MemoryGraphOwnerBinding, MemoryGraphRecallIndexDoc,
    MemoryGraphRevisionDoc, MemoryGraphScopeManifest, VerifiedPurgedCrossOwnerSuccessor,
    LONG_TERM_CONTROL_REVISION_NAMESPACE, LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
    MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE, MEMORY_GRAPH_BACKLINK_NAMESPACE,
    MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE, MEMORY_GRAPH_EDGE_NAMESPACE,
    MEMORY_GRAPH_INDEX_NAMESPACE, MEMORY_GRAPH_MANIFEST_NAMESPACE,
    MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE, MEMORY_GRAPH_NODE_NAMESPACE,
    MEMORY_GRAPH_REVISION_NAMESPACE,
};
use bm_core::skills::{
    agent_tool_experience_scope_manifest_key, runtime_skill_scope_manifest_key,
    AgentToolExperienceHeadBindingV1, AgentToolExperienceHeadStateV3,
    AgentToolExperienceOwnerHeadV3, AgentToolExperienceRetainedRevisionDigestV3,
    AgentToolExperienceRevisionMaterialV4, AgentToolExperienceScopeManifestV1,
    RuntimeSkillOwnerBinding, RuntimeSkillOwnerRecord, RuntimeSkillScopeManifest,
};
use bm_core::{Error, Result};
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::runtime::recall_store::{
    AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE, AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
    AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE, LONG_TERM_HEAD_MANIFEST_NAMESPACE,
    LONG_TERM_VERSION_MATERIAL_NAMESPACE, LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE,
    RUNTIME_SKILL_RECORD_NAMESPACE, RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
};
use crate::storage::config::StoreCapacityBudget;
use crate::storage::schema::{STORE_SCHEMA_ID, STORE_SCHEMA_VERSION};
use crate::storage::types::StoreSnapshot;

pub(crate) fn validate_snapshot_schema_and_events(
    snapshot: &StoreSnapshot,
    stage: &'static str,
) -> Result<()> {
    if snapshot.schema_id != STORE_SCHEMA_ID || snapshot.schema_version != STORE_SCHEMA_VERSION {
        return Err(Error::config(
            stage,
            format!(
                "unsupported store snapshot schema version {}/{}",
                snapshot.schema_id, snapshot.schema_version
            ),
        ));
    }
    let mut seen_event_ids = BTreeSet::new();
    for event in &snapshot.events {
        if !seen_event_ids.insert(event.event_id.as_str()) {
            return Err(Error::config(
                stage,
                format!("duplicate event id in snapshot: {}", event.event_id),
            ));
        }
    }
    Ok(())
}

pub(crate) fn validate_snapshot_byte_budget(
    snapshot: &StoreSnapshot,
    limit: usize,
    direction: &'static str,
) -> Result<()> {
    let encoded_len = bm_core::compact_runtime::json::to_vec(snapshot)
        .map(|bytes| bytes.len())
        .map_err(|error| Error::config("store_snapshot_budget", error.to_string()))?;
    if encoded_len > limit {
        return Err(Error::config(
            "store_budget_exceeded",
            format!("store snapshot {direction} bytes {encoded_len} exceed budget {limit}"),
        ));
    }
    Ok(())
}

fn decode_keyed_docs<T: DeserializeOwned>(
    raw_map: &BTreeMap<String, Value>,
    stage: &'static str,
    label: &str,
    mut verify_key: impl FnMut(&str, &T) -> Result<()>,
) -> Result<BTreeMap<String, T>> {
    let mut out = BTreeMap::new();
    for (key, raw) in raw_map {
        let doc: T = bm_core::compact_runtime::json::from_value_ref(raw)
            .map_err(|e| Error::config(stage, format!("invalid {label}: {e}")))?;
        verify_key(key, &doc)?;
        out.insert(key.clone(), doc);
    }
    Ok(out)
}

fn cfg(stage: &'static str, msg: impl Into<String>) -> Error {
    Error::config(stage, msg.into())
}

fn require_exact_key_set<V>(
    map: &BTreeMap<String, V>,
    expected: &BTreeSet<String>,
    stage: &'static str,
    msg: &'static str,
) -> Result<()> {
    if map.len() != expected.len() || map.keys().any(|k| !expected.contains(k)) {
        return Err(cfg(stage, msg));
    }
    Ok(())
}

fn add_dep_keys(
    deps: &[bm_core::memory::MemoryGraphDependencyRef],
    out: &mut BTreeSet<String>,
    stage: &'static str,
    msg: &'static str,
) -> Result<()> {
    if deps.iter().any(|d| !out.insert(d.storage_key.clone())) {
        return Err(cfg(stage, msg));
    }
    Ok(())
}

fn resolve_dep_docs<T: Clone>(
    deps: &[bm_core::memory::MemoryGraphDependencyRef],
    docs: &BTreeMap<String, T>,
    stage: &'static str,
    msg: &'static str,
) -> Result<Vec<T>> {
    deps.iter()
        .map(|d| {
            docs.get(&d.storage_key)
                .cloned()
                .ok_or_else(|| cfg(stage, msg))
        })
        .collect()
}

fn resolve_leaf_docs<M, T: Clone>(
    mems: &[M],
    docs: &BTreeMap<String, T>,
    key_of: impl Fn(&M) -> &str,
    matches: impl Fn(&M, &T) -> bool,
    stage: &'static str,
    msg: &'static str,
) -> Result<Vec<T>> {
    mems.iter()
        .map(|m| {
            docs.get(key_of(m))
                .filter(|doc| matches(m, doc))
                .cloned()
                .ok_or_else(|| cfg(stage, msg))
        })
        .collect()
}

fn decode_memberships<T: DeserializeOwned>(
    raw: &BTreeMap<String, Value>,
    expected: &BTreeSet<String>,
    stage: &'static str,
    label: &str,
    mem_key: impl Fn(&T) -> &str,
    doc_key: impl Fn(&T) -> &str,
) -> Result<(BTreeMap<String, T>, BTreeSet<String>)> {
    require_exact_key_set(
        raw,
        expected,
        stage,
        "memory graph membership closure mismatch",
    )?;
    let mut doc_keys = BTreeSet::new();
    let decoded = decode_keyed_docs(raw, stage, label, |k, mem| {
        if mem_key(mem) != k {
            return Err(cfg(stage, format!("{label} key mismatch")));
        }
        doc_keys.insert(doc_key(mem).to_string());
        Ok(())
    })?;
    Ok((decoded, doc_keys))
}

fn decode_leaves<T: DeserializeOwned>(
    raw: &BTreeMap<String, Value>,
    expected: &BTreeSet<String>,
    stage: &'static str,
    label: &str,
    msg: &'static str,
) -> Result<BTreeMap<String, T>> {
    require_exact_key_set(raw, expected, stage, msg)?;
    decode_keyed_docs(raw, stage, label, |_, _| Ok(()))
}

static EMPTY_NS: BTreeMap<String, Value> = BTreeMap::new();

fn ns_docs<'a>(snapshot: &'a StoreSnapshot, ns: &str) -> &'a BTreeMap<String, Value> {
    snapshot.json.get(ns).unwrap_or(&EMPTY_NS)
}

pub(crate) fn validate_graph_snapshot_closure(
    snapshot: &StoreSnapshot,
    stage: &'static str,
) -> Result<()> {
    let ns = |name| ns_docs(snapshot, name);
    let manifests = ns(MEMORY_GRAPH_MANIFEST_NAMESPACE);
    let revisions = ns(MEMORY_GRAPH_REVISION_NAMESPACE);
    let indexes = ns(MEMORY_GRAPH_INDEX_NAMESPACE);
    let node_mems = ns(MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE);
    let edge_mems = ns(MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE);
    let backlink_mems = ns(MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE);
    let nodes = ns(MEMORY_GRAPH_NODE_NAMESPACE);
    let edges = ns(MEMORY_GRAPH_EDGE_NAMESPACE);
    let backlinks = ns(MEMORY_GRAPH_BACKLINK_NAMESPACE);
    if [
        manifests,
        revisions,
        indexes,
        node_mems,
        edge_mems,
        backlink_mems,
        nodes,
        edges,
        backlinks,
    ]
    .iter()
    .all(|m| m.is_empty())
    {
        return Ok(());
    }

    let decoded_manifests = decode_keyed_docs::<MemoryGraphScopeManifest>(
        manifests,
        stage,
        "graph scope manifest",
        |key, manifest| {
            let (s, u) = (&manifest.memory_space_id, &manifest.mounted_subject_id);
            if memory_graph_scope_manifest_key(s, u) != *key {
                return Err(Error::config(stage, "memory graph manifest key mismatch"));
            }
            if manifest.revision.storage_key != memory_graph_scope_revision_key(s, u) {
                return Err(Error::config(stage, "memory graph revision key mismatch"));
            }
            let report = validate_memory_graph_scope_manifest(manifest);
            if !report.failures.is_empty() {
                return Err(Error::config(
                    stage,
                    format!("invalid memory graph manifest: {:?}", report.failures),
                ));
            }
            Ok(())
        },
    )?;

    let mut expected_revisions = BTreeMap::<String, MemoryGraphScopeManifest>::new();
    let (mut exp_idx, mut exp_nm, mut exp_em, mut exp_bm) = Default::default();
    let add = |deps: &[bm_core::memory::MemoryGraphDependencyRef],
               out: &mut BTreeSet<String>,
               msg| add_dep_keys(deps, out, stage, msg);
    for manifest in decoded_manifests.into_values() {
        add(
            &manifest.recall_indexes,
            &mut exp_idx,
            "duplicate graph index key",
        )?;
        add(
            &manifest.node_memberships,
            &mut exp_nm,
            "duplicate graph node mem key",
        )?;
        add(
            &manifest.edge_memberships,
            &mut exp_em,
            "duplicate graph edge mem key",
        )?;
        add(
            &manifest.backlink_memberships,
            &mut exp_bm,
            "duplicate graph backlink mem key",
        )?;
        if expected_revisions
            .insert(manifest.revision.storage_key.clone(), manifest)
            .is_some()
        {
            return Err(cfg(stage, "duplicate memory graph revision key"));
        }
    }

    require_exact_map_keys(
        revisions,
        &expected_revisions,
        stage,
        "memory graph revision closure mismatch",
    )?;
    let _ = decode_keyed_docs::<MemoryGraphRevisionDoc>(
        revisions,
        stage,
        "graph revision doc",
        |k, rev| {
            let m = expected_revisions
                .get(k)
                .ok_or_else(|| cfg(stage, "memory graph revision closure mismatch"))?;
            let r = validate_memory_graph_revision_doc(m, rev);
            if !r.failures.is_empty() {
                return Err(cfg(
                    stage,
                    format!("invalid memory graph revision: {:?}", r.failures),
                ));
            }
            Ok(())
        },
    )?;

    require_exact_key_set(
        indexes,
        &exp_idx,
        stage,
        "memory graph recall index closure mismatch",
    )?;
    let decoded_indexes = decode_keyed_docs::<MemoryGraphRecallIndexDoc>(
        indexes,
        stage,
        "graph recall index doc",
        |k, doc| {
            if doc.index_key != *k {
                return Err(cfg(stage, "memory graph recall index key mismatch"));
            }
            Ok(())
        },
    )?;
    let (decoded_node_mems, exp_nodes) = decode_memberships::<MemoryGraphNodeMembership>(
        node_mems,
        &exp_nm,
        stage,
        "graph node membership",
        |m| &m.membership_key,
        |m| &m.document_key,
    )?;
    let (decoded_edge_mems, exp_edges) = decode_memberships::<MemoryGraphEdgeMembership>(
        edge_mems,
        &exp_em,
        stage,
        "graph edge membership",
        |m| &m.membership_key,
        |m| &m.document_key,
    )?;
    let (decoded_backlink_mems, exp_bl) = decode_memberships::<MemoryGraphBacklinkMembership>(
        backlink_mems,
        &exp_bm,
        stage,
        "graph backlink membership",
        |m| &m.membership_key,
        |m| &m.document_key,
    )?;
    let decoded_nodes = decode_leaves::<MemoryGraphNode>(
        nodes,
        &exp_nodes,
        stage,
        "graph node doc",
        "memory graph node closure mismatch",
    )?;
    let decoded_edges = decode_leaves::<MemoryGraphEdge>(
        edges,
        &exp_edges,
        stage,
        "graph edge doc",
        "memory graph edge closure mismatch",
    )?;
    let decoded_backlinks = decode_leaves::<EvidenceBacklink>(
        backlinks,
        &exp_bl,
        stage,
        "graph backlink doc",
        "memory graph backlink closure mismatch",
    )?;

    for manifest in expected_revisions.values() {
        let scope_indexes = resolve_dep_docs(
            &manifest.recall_indexes,
            &decoded_indexes,
            stage,
            "memory graph recall index missing",
        )?;
        let scope_node_mems = resolve_dep_docs(
            &manifest.node_memberships,
            &decoded_node_mems,
            stage,
            "memory graph node membership missing",
        )?;
        let scope_edge_mems = resolve_dep_docs(
            &manifest.edge_memberships,
            &decoded_edge_mems,
            stage,
            "memory graph edge membership missing",
        )?;
        let scope_backlink_mems = resolve_dep_docs(
            &manifest.backlink_memberships,
            &decoded_backlink_mems,
            stage,
            "memory graph backlink membership missing",
        )?;
        let scope_nodes = resolve_leaf_docs(
            &scope_node_mems,
            &decoded_nodes,
            |m| &m.document_key,
            |m, d| d.node_id == m.node_id,
            stage,
            "memory graph node document key mismatch",
        )?;
        let scope_edges = resolve_leaf_docs(
            &scope_edge_mems,
            &decoded_edges,
            |m| &m.document_key,
            |m, d| d.edge_id == m.edge_id,
            stage,
            "memory graph edge document key mismatch",
        )?;
        let scope_backlinks = resolve_leaf_docs(
            &scope_backlink_mems,
            &decoded_backlinks,
            |m| &m.document_key,
            |m, d| memory_graph_backlink_key(&d.source_kind, &d.source_id) == m.backlink_key,
            stage,
            "memory graph backlink document key mismatch",
        )?;
        let owner_bindings: Vec<_> = scope_node_mems
            .iter()
            .map(|m| MemoryGraphOwnerBinding {
                node_id: m.node_id.clone(),
                owner_ref: m.owner_ref.clone(),
                owner_revision: m.owner_revision,
                visible: true,
            })
            .collect();
        let chain = validate_memory_graph_physical_chain(
            manifest,
            &scope_indexes,
            &scope_node_mems,
            &scope_edge_mems,
            &scope_backlink_mems,
            &scope_nodes,
            &scope_edges,
            &scope_backlinks,
            &owner_bindings,
        );
        if !chain.failures.is_empty() {
            return Err(cfg(
                stage,
                format!("invalid memory graph physical chain: {:?}", chain.failures),
            ));
        }
    }
    Ok(())
}

pub(crate) fn validate_typed_scope_roots_snapshot_closure(
    snapshot: &StoreSnapshot,
    capacity: StoreCapacityBudget,
    stage: &'static str,
) -> Result<()> {
    validate_long_term_version_snapshot_closure(snapshot, capacity, stage)?;
    validate_runtime_skill_snapshot_closure(snapshot, capacity, stage)?;
    validate_agent_tool_experience_snapshot_closure(snapshot, capacity, stage)?;
    Ok(())
}

fn require_exact_map_keys<V1, V2>(
    actual: &BTreeMap<String, V1>,
    expected: &BTreeMap<String, V2>,
    stage: &'static str,
    msg: &'static str,
) -> Result<()> {
    if actual.len() != expected.len() || actual.keys().any(|k| !expected.contains_key(k)) {
        return Err(cfg(stage, msg));
    }
    Ok(())
}

fn validate_long_term_version_snapshot_closure(
    snapshot: &StoreSnapshot,
    capacity: StoreCapacityBudget,
    stage: &'static str,
) -> Result<()> {
    let manifests = ns_docs(snapshot, LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE);
    let heads = ns_docs(snapshot, LONG_TERM_HEAD_MANIFEST_NAMESPACE);
    let materials = ns_docs(snapshot, LONG_TERM_VERSION_MATERIAL_NAMESPACE);
    if manifests.is_empty() && heads.is_empty() && materials.is_empty() {
        return Ok(());
    }

    let map_e = |e: Error| cfg(stage, e.to_string());
    let mut expected_heads = BTreeSet::new();
    let decoded_manifests = decode_keyed_docs::<LongTermMemoryVersionScopeManifest>(
        manifests,
        stage,
        "long-term scope manifest",
        |key, m| {
            let canonical =
                long_term_version_scope_manifest_key(&m.memory_space_id, &m.factual_owner_id)
                    .map_err(map_e)?;
            if canonical != *key || m.physical_key != *key {
                return Err(cfg(stage, "long-term version scope manifest key mismatch"));
            }
            for binding in &m.head_bindings {
                if !expected_heads.insert(binding.head_physical_key.clone()) {
                    return Err(cfg(stage, "duplicate long-term head binding"));
                }
            }
            Ok(())
        },
    )?;
    require_exact_key_set(
        heads,
        &expected_heads,
        stage,
        "long-term version head scope root closure mismatch",
    )?;

    let mut heads_by_manifest = BTreeMap::<String, Vec<LongTermMemoryHeadManifest>>::new();
    let mut expected_material_keys = BTreeSet::new();
    let _ = decode_keyed_docs::<LongTermMemoryHeadManifest>(
        heads,
        stage,
        "long-term head manifest",
        |key, h| {
            let canonical =
                long_term_version_head_key(&h.memory_space_id, &h.factual_owner_id, &h.owner_ref)
                    .map_err(map_e)?;
            if canonical != *key || !h.validate_contract().accepted {
                return Err(cfg(stage, "invalid long-term head manifest"));
            }
            let mk = long_term_version_scope_manifest_key(&h.memory_space_id, &h.factual_owner_id)
                .map_err(map_e)?;
            if !decoded_manifests.contains_key(&mk) {
                return Err(cfg(
                    stage,
                    "long-term version head scope root closure mismatch",
                ));
            }
            for r in &h.retained_revision_digests {
                let mat_key = long_term_version_material_key(
                    &h.memory_space_id,
                    &h.factual_owner_id,
                    &h.owner_ref,
                    r.owner_revision,
                )
                .map_err(map_e)?;
                if !expected_material_keys.insert(mat_key) {
                    return Err(cfg(stage, "duplicate long-term retained material key"));
                }
            }
            heads_by_manifest.entry(mk).or_default().push(h.clone());
            Ok(())
        },
    )?;
    require_exact_key_set(
        materials,
        &expected_material_keys,
        stage,
        "long-term version material closure mismatch",
    )?;

    let mut materials_by_manifest = BTreeMap::<String, Vec<LongTermMemoryVersionMaterial>>::new();
    let _ = decode_keyed_docs::<LongTermMemoryVersionMaterial>(
        materials,
        stage,
        "long-term material",
        |key, mat| {
            let canonical = long_term_version_material_key(
                &mat.memory_space_id,
                &mat.factual_owner_id,
                &mat.owner_ref,
                mat.owner_revision,
            )
            .map_err(map_e)?;
            if canonical != *key || !mat.validate_contract().accepted {
                return Err(cfg(stage, "long-term version material digest mismatch"));
            }
            let mk =
                long_term_version_scope_manifest_key(&mat.memory_space_id, &mat.factual_owner_id)
                    .map_err(map_e)?;
            materials_by_manifest
                .entry(mk)
                .or_default()
                .push(mat.clone());
            Ok(())
        },
    )?;

    let control_revisions = ns_docs(snapshot, LONG_TERM_CONTROL_REVISION_NAMESPACE);
    let control_tombstones = ns_docs(snapshot, LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE);
    for (key, manifest) in &decoded_manifests {
        let scope_heads = heads_by_manifest.remove(key).unwrap_or_default();
        let scope_materials = materials_by_manifest.remove(key).unwrap_or_default();
        let head_owners: BTreeSet<_> = scope_heads.iter().map(|h| &h.owner_ref).collect();
        for head in &scope_heads {
            let tomb_key = scoped_long_term_control_storage_key(
                &manifest.memory_space_id,
                LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
                &head.owner_ref.owner_id,
            )
            .map_err(map_e)?;
            if let Some(tomb_raw) = control_tombstones.get(&tomb_key) {
                let tomb: LongTermMemoryTombstone =
                    bm_core::compact_runtime::json::from_value_ref(tomb_raw)
                        .map_err(|e| cfg(stage, format!("invalid long-term tombstone: {e}")))?;
                if tomb.validate_contract().is_err()
                    || matches!(
                        tomb.operation,
                        LongTermControlOperation::Delete | LongTermControlOperation::ForgetByQuery
                    )
                    || (tomb.operation == LongTermControlOperation::Supersede
                        && head.terminal_transition_ref.is_none())
                {
                    return Err(cfg(
                        stage,
                        "live long-term head collides with purge tombstone",
                    ));
                }
            }
        }
        let materials_by_ref: BTreeMap<_, _> = scope_materials
            .iter()
            .map(|m| (m.owner_revision_ref(), m))
            .collect();
        let mut scope_transitions = Vec::with_capacity(manifest.transition_bindings.len());
        let mut scope_purged_successors = Vec::new();
        for tb in &manifest.transition_bindings {
            let ctrl_raw = control_revisions
                .get(&tb.control_revision_physical_key)
                .ok_or_else(|| cfg(stage, "long-term transition control revision missing"))?;
            let ctrl: LongTermMemoryControlRevision =
                bm_core::compact_runtime::json::from_value_ref(ctrl_raw)
                    .map_err(|e| cfg(stage, format!("invalid long-term control revision: {e}")))?;
            let expected_ctrl_key = scoped_long_term_control_storage_key(
                &manifest.memory_space_id,
                LONG_TERM_CONTROL_REVISION_NAMESPACE,
                &ctrl.revision_id,
            )
            .map_err(map_e)?;
            let pred = materials_by_ref.get(&ctrl.transition.predecessor).copied();
            let succ = ctrl
                .transition
                .successor
                .as_ref()
                .and_then(|s| materials_by_ref.get(s).copied());
            if ctrl.validate_contract().is_err()
                || ctrl.memory_space_id != manifest.memory_space_id
                || ctrl.factual_owner_id != manifest.factual_owner_id
                || ctrl.transition.predecessor != tb.predecessor
                || expected_ctrl_key != tb.control_revision_physical_key
                || ctrl.content_digest != tb.control_revision_content_digest
                || pred.is_none_or(|p| ctrl.predecessor_material_digest != p.content_digest)
            {
                return Err(cfg(stage, "long-term transition control revision drift"));
            }
            let pred_mat = pred.expect("checked pred is Some");
            if let (Some(succ_ref), None) = (ctrl.transition.successor.as_ref(), succ) {
                if head_owners.contains(&succ_ref.owner_ref)
                    || scope_materials
                        .iter()
                        .any(|m| m.owner_ref == succ_ref.owner_ref)
                {
                    return Err(cfg(stage, "long-term transition control revision drift"));
                }
                let tomb_key = scoped_long_term_control_storage_key(
                    &manifest.memory_space_id,
                    LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
                    &succ_ref.owner_ref.owner_id,
                )
                .map_err(map_e)?;
                let tomb_raw = control_tombstones
                    .get(&tomb_key)
                    .ok_or_else(|| cfg(stage, "long-term transition control revision drift"))?;
                let tomb: LongTermMemoryTombstone =
                    bm_core::compact_runtime::json::from_value_ref(tomb_raw)
                        .map_err(|_| cfg(stage, "long-term transition control revision drift"))?;
                let mut succ_revs = Vec::with_capacity(tomb.purged_control_revision_ids.len());
                for rev_id in &tomb.purged_control_revision_ids {
                    let rev_key = scoped_long_term_control_storage_key(
                        &manifest.memory_space_id,
                        LONG_TERM_CONTROL_REVISION_NAMESPACE,
                        rev_id,
                    )
                    .map_err(map_e)?;
                    let rev_raw = control_revisions
                        .get(&rev_key)
                        .ok_or_else(|| cfg(stage, "long-term transition control revision drift"))?;
                    let rev: LongTermMemoryControlRevision =
                        bm_core::compact_runtime::json::from_value_ref(rev_raw).map_err(|_| {
                            cfg(stage, "long-term transition control revision drift")
                        })?;
                    succ_revs.push(rev);
                }
                let proof =
                    VerifiedPurgedCrossOwnerSuccessor::verify(&ctrl, pred_mat, &tomb, &succ_revs)
                        .map_err(|_| cfg(stage, "long-term transition control revision drift"))?;
                scope_purged_successors.push(proof);
            } else if ctrl.successor_material_digest.as_deref()
                != succ.map(|m| m.content_digest.as_str())
            {
                return Err(cfg(stage, "long-term transition control revision drift"));
            }
            scope_transitions.push(ctrl.transition);
        }
        let max_retained = scope_heads
            .iter()
            .map(|h| h.retained_revision_digests.len())
            .max()
            .unwrap_or(1)
            .max(1)
            .min(capacity.kv_max_entries.max(1));
        let report = manifest.validate_exact(
            &scope_heads,
            &scope_materials,
            &scope_transitions,
            &manifest.transition_bindings,
            max_retained,
            &scope_purged_successors,
        );
        if !report.accepted {
            return Err(cfg(
                stage,
                format!(
                    "long-term scope manifest closure validation failed: {:?}",
                    report.failures
                ),
            ));
        }
    }
    if !heads_by_manifest.is_empty() || !materials_by_manifest.is_empty() {
        return Err(cfg(stage, "long-term version scope closure mismatch"));
    }
    Ok(())
}

fn validate_runtime_skill_snapshot_closure(
    snapshot: &StoreSnapshot,
    capacity: StoreCapacityBudget,
    stage: &'static str,
) -> Result<()> {
    let manifests = ns_docs(snapshot, RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE);
    let owners = ns_docs(snapshot, RUNTIME_SKILL_RECORD_NAMESPACE);
    if manifests.is_empty() && owners.is_empty() {
        return Ok(());
    }
    let map_e = |e: Error| cfg(stage, e.to_string());
    let mut bindings_by_manifest = BTreeMap::<String, Vec<RuntimeSkillOwnerBinding>>::new();
    let _ = decode_keyed_docs::<RuntimeSkillOwnerRecord>(
        owners,
        stage,
        "runtime skill owner",
        |k, o| {
            if o.physical_key != *k {
                return Err(cfg(stage, "runtime skill owner key mismatch"));
            }
            let mk = runtime_skill_scope_manifest_key(&o.memory_space_id, &o.owning_scope)
                .map_err(map_e)?;
            bindings_by_manifest
                .entry(mk)
                .or_default()
                .push(RuntimeSkillOwnerBinding::from_record(o).map_err(map_e)?);
            Ok(())
        },
    )?;
    require_exact_map_keys(
        manifests,
        &bindings_by_manifest,
        stage,
        "runtime skill scope manifest closure mismatch",
    )?;
    let _ = decode_keyed_docs::<RuntimeSkillScopeManifest>(
        manifests,
        stage,
        "runtime skill manifest",
        |k, m| {
            let bindings = bindings_by_manifest.remove(k).unwrap_or_default();
            m.validate_exact(
                &m.memory_space_id,
                &m.owning_scope,
                bindings,
                capacity.kv_max_entries.max(1),
            )
            .map_err(map_e)
        },
    )?;
    Ok(())
}

fn validate_agent_tool_experience_snapshot_closure(
    snapshot: &StoreSnapshot,
    capacity: StoreCapacityBudget,
    stage: &'static str,
) -> Result<()> {
    let manifests = ns_docs(snapshot, AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE);
    let heads = ns_docs(snapshot, AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE);
    let materials = ns_docs(snapshot, AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE);
    if manifests.is_empty() && heads.is_empty() && materials.is_empty() {
        return Ok(());
    }
    let map_e = |e: Error| cfg(stage, e.to_string());
    let mut bindings_by_manifest = BTreeMap::<String, Vec<AgentToolExperienceHeadBindingV1>>::new();
    let mut expected_materials =
        BTreeMap::<String, AgentToolExperienceRetainedRevisionDigestV3>::new();
    decode_keyed_docs::<AgentToolExperienceOwnerHeadV3>(
        heads,
        stage,
        "agent tool experience head",
        |k, head| {
            if head.physical_key != *k || !head.validate_contract().accepted {
                return Err(cfg(stage, "invalid agent tool experience head contract"));
            }
            let mk =
                agent_tool_experience_scope_manifest_key(&head.memory_space_id, &head.owning_scope)
                    .map_err(map_e)?;
            bindings_by_manifest
                .entry(mk)
                .or_default()
                .push(AgentToolExperienceHeadBindingV1::from_head(head).map_err(map_e)?);
            if head.state == AgentToolExperienceHeadStateV3::Active {
                for r in &head.retained_revisions {
                    expected_materials.insert(r.material_key.clone(), r.clone());
                }
            }
            Ok(())
        },
    )?;
    require_exact_map_keys(
        manifests,
        &bindings_by_manifest,
        stage,
        "agent tool experience scope manifest closure mismatch",
    )?;
    decode_keyed_docs::<AgentToolExperienceScopeManifestV1>(
        manifests,
        stage,
        "agent tool experience manifest",
        |k, m| {
            if m.physical_key != *k {
                return Err(cfg(stage, "agent tool experience manifest key mismatch"));
            }
            let bindings = bindings_by_manifest.remove(k).unwrap_or_default();
            m.validate_exact(bindings, capacity.kv_max_entries.max(1))
                .map_err(map_e)
        },
    )?;
    require_exact_map_keys(
        materials,
        &expected_materials,
        stage,
        "agent tool experience material closure mismatch",
    )?;
    decode_keyed_docs::<AgentToolExperienceRevisionMaterialV4>(
        materials,
        stage,
        "agent tool experience material",
        |k, mat| {
            let actual =
                AgentToolExperienceRetainedRevisionDigestV3::from_material(mat).map_err(map_e)?;
            if mat.physical_key != *k || expected_materials.get(k) != Some(&actual) {
                return Err(cfg(stage, "agent tool experience material digest mismatch"));
            }
            Ok(())
        },
    )?;
    Ok(())
}
