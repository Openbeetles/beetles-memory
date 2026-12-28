//! Full Memory Graph post-image closure verification over `StorageSnapshot` + `WriteBatch`.
//!
//! Enforces `bm_core::memory::validate_memory_graph_post_image` (and snapshot-with-owners mode),
//! `allow_missing_before_owners` (`graph_repair_authorized`), monotonic revision successors,
//! node/edge transcript evidence availability, and orphan transcript backlink rejection.

use std::collections::{BTreeMap, BTreeSet};

use bm_core::memory::{
    memory_graph_scope_digest, memory_graph_scope_manifest_key,
    scoped_governed_evidence_document_key, validate_memory_graph_post_image, ConversationKey,
    EvidenceBacklink, GovernedEvidenceDocument, GovernedMemoryOwnerPlane, GovernedMemoryOwnerRef,
    LongTermMemoryHeadManifest, LongTermMemoryVersionMaterial, MemoryGraphBacklinkMembership,
    MemoryGraphEdge, MemoryGraphEdgeMembership, MemoryGraphNode, MemoryGraphNodeMembership,
    MemoryGraphPostImageClosure, MemoryGraphRecallIndexDoc, MemoryGraphRevisionDoc,
    MemoryGraphScopeManifest, MemoryGraphUntouchedEvidenceOwner, TranscriptTurnHeader,
    MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE, MEMORY_GRAPH_BACKLINK_NAMESPACE,
    MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE, MEMORY_GRAPH_EDGE_NAMESPACE,
    MEMORY_GRAPH_INDEX_NAMESPACE, MEMORY_GRAPH_MANIFEST_NAMESPACE,
    MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE, MEMORY_GRAPH_NODE_NAMESPACE,
    MEMORY_GRAPH_REVISION_NAMESPACE,
};
use bm_core::{Error, Result};

use crate::storage::backend::StorageSnapshot;
use crate::storage::schema::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE;
use crate::storage::types::{Mutation, WriteBatch};

use super::evidence_manifest::{
    governed_evidence_source_claim_manifest_key, GovernedEvidenceSourceClaimManifest,
    GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE,
};
use super::facet_post_image::project_long_term_evidence_in_overlay;
use super::graph_facet::{
    batch_graph_scope_keys, batch_keys_in_ns, build_batch_overlay, ensure_post_image_validation,
    governed_image, is_graph_namespace, pin_graph_read_keys, resolve_ltm_material_image,
    scoped_graph_after_keys, verify_graph_mutations_covered, withdraws_source, GRAPH_NAMESPACES,
};
use super::manifests::GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE;
use super::{LONG_TERM_HEAD_MANIFEST_NAMESPACE, LONG_TERM_VERSION_MATERIAL_NAMESPACE};

const GRAPH_POST_IMAGE_STAGE: &str = "memory_write_transaction_graph_post_image_invalid";
const GRAPH_SOURCE_STAGE: &str = "long_term_source_graph";

/// Validates complete Memory Graph post-image closure for every graph scope touched by `batch`
/// (including transcript source withdrawals and evidence owner changes), rejecting unvalidated
/// cross-scope graph mutations and pinning OCC read-set preconditions in `batch`.
pub(crate) fn validate_governed_graph_post_image_in_batch(
    snap: &dyn StorageSnapshot,
    memory_space_id: &str,
    batch: &mut WriteBatch,
    graph_repair_authorized: bool,
) -> Result<()> {
    let mut graph_touched = false;
    let mut evidence_owner_touched = false;
    let mut source_withdrawal = false;
    for m in &batch.mutations {
        match m {
            Mutation::PutJson {
                namespace, value, ..
            } => {
                if is_graph_namespace(namespace) {
                    graph_touched = true;
                }
                if namespace == GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE {
                    evidence_owner_touched = true;
                }
                if namespace == CONVERSATION_TRANSCRIPT_TURN_NAMESPACE && withdraws_source(value) {
                    source_withdrawal = true;
                }
            }
            Mutation::DeleteJson { namespace, .. }
            | Mutation::DeleteJsonIfPresent { namespace, .. } => {
                if is_graph_namespace(namespace) {
                    graph_touched = true;
                }
                if namespace == GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE {
                    evidence_owner_touched = true;
                }
                if namespace == CONVERSATION_TRANSCRIPT_TURN_NAMESPACE {
                    source_withdrawal = true;
                }
            }
            _ => {}
        }
    }
    if !graph_touched && !evidence_owner_touched && !source_withdrawal {
        return Ok(());
    }
    let overlay = build_batch_overlay(batch);
    let batch_manifest_keys = batch_keys_in_ns(batch, MEMORY_GRAPH_MANIFEST_NAMESPACE);
    if (graph_touched || evidence_owner_touched) && batch_manifest_keys.is_empty() {
        return Err(Error::config(
            GRAPH_POST_IMAGE_STAGE,
            "governed graph or evidence owner effects require a typed graph manifest mutation",
        ));
    }
    let mut read_keys = BTreeSet::<(String, String)>::new();
    if evidence_owner_touched {
        for k in batch_keys_in_ns(batch, GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE) {
            let img = governed_image::<GovernedEvidenceDocument>(
                snap,
                &overlay,
                GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE,
                &k,
                GRAPH_POST_IMAGE_STAGE,
                &mut read_keys,
            )?;
            let Some(doc) = img.after.as_ref().or(img.before.as_ref()) else {
                continue;
            };
            let required =
                memory_graph_scope_manifest_key(&doc.memory_space_id, &doc.mounted_subject_id);
            if !batch_manifest_keys.contains(&required) {
                return Err(Error::config(
                    GRAPH_POST_IMAGE_STAGE,
                    "evidence owner mutation requires a matching same-scope graph manifest mutation",
                ));
            }
        }
    }
    let mut manifest_keys = batch_manifest_keys.clone();
    if source_withdrawal {
        let existing_manifests = snap.list_json_prefix(MEMORY_GRAPH_MANIFEST_NAMESPACE, "")?;
        let existing_count = existing_manifests.len();
        crate::runtime::governance_store::digest::merge_preconditions_with_stage(
            &mut batch.preconditions,
            [crate::storage::types::Precondition::JsonPrefixCount {
                namespace: MEMORY_GRAPH_MANIFEST_NAMESPACE.to_string(),
                prefix: String::new(),
                expected_count: existing_count,
            }],
            GRAPH_POST_IMAGE_STAGE,
        )?;
        for (k, raw) in existing_manifests {
            read_keys.insert((MEMORY_GRAPH_MANIFEST_NAMESPACE.to_string(), k.clone()));
            let effective = overlay
                .get(&(MEMORY_GRAPH_MANIFEST_NAMESPACE.to_string(), k.clone()))
                .cloned()
                .unwrap_or(Some(raw));
            if let Some(val) = effective {
                let m = bm_core::compact_runtime::json::from_value_ref::<MemoryGraphScopeManifest>(
                    &val,
                )
                .map_err(|e| {
                    Error::config(
                        GRAPH_POST_IMAGE_STAGE,
                        format!("existing graph manifest `{k}` decode failed: {e}"),
                    )
                })?;
                if m.memory_space_id == memory_space_id {
                    manifest_keys.insert(k);
                }
            }
        }
    }
    if manifest_keys.is_empty() {
        pin_graph_read_keys(snap, batch, read_keys, GRAPH_POST_IMAGE_STAGE)?;
        return Ok(());
    }
    let mut validated_scope_digests = BTreeSet::<String>::new();
    for manifest_key in &manifest_keys {
        let manifest = governed_image::<MemoryGraphScopeManifest>(
            snap,
            &overlay,
            MEMORY_GRAPH_MANIFEST_NAMESPACE,
            manifest_key,
            GRAPH_POST_IMAGE_STAGE,
            &mut read_keys,
        )?;
        let Some(ref_manifest) = manifest.after.as_ref().or(manifest.before.as_ref()) else {
            return Err(Error::config(
                GRAPH_POST_IMAGE_STAGE,
                "graph manifest mutation has no typed before or after image",
            ));
        };
        if ref_manifest.memory_space_id != memory_space_id
            || *manifest_key
                != memory_graph_scope_manifest_key(
                    &ref_manifest.memory_space_id,
                    &ref_manifest.mounted_subject_id,
                )
        {
            return Err(Error::config(
                GRAPH_POST_IMAGE_STAGE,
                "graph manifest scope is non-canonical or crosses MemorySpace ownership",
            ));
        }
        let subject_id = ref_manifest.mounted_subject_id.as_str();
        let scope_digest = memory_graph_scope_digest(memory_space_id, subject_id);
        validated_scope_digests.insert(scope_digest.clone());
        let graph_touched_in_scope = batch_manifest_keys.contains(manifest_key)
            || GRAPH_NAMESPACES
                .iter()
                .any(|ns| !batch_graph_scope_keys(batch, ns, &scope_digest).is_empty());
        if graph_touched_in_scope && !batch_manifest_keys.contains(manifest_key) {
            return Err(Error::config(
                GRAPH_POST_IMAGE_STAGE,
                "governed graph scope effects require a matching manifest mutation",
            ));
        }
        let expected_after_manifests: BTreeSet<String> = manifest
            .after
            .as_ref()
            .map(|_| BTreeSet::from([manifest_key.clone()]))
            .unwrap_or_default();
        if scoped_graph_after_keys(
            snap,
            &overlay,
            MEMORY_GRAPH_MANIFEST_NAMESPACE,
            &scope_digest,
        )? != expected_after_manifests
        {
            return Err(Error::config(
                GRAPH_POST_IMAGE_STAGE,
                "graph after-state manifest keys must exactly match the transaction scope closure",
            ));
        }
        let expected_after_rev: BTreeSet<String> = manifest
            .after
            .as_ref()
            .map(|m| BTreeSet::from([m.revision.storage_key.clone()]))
            .unwrap_or_default();
        let expected_after_nm: BTreeSet<String> = manifest
            .after
            .as_ref()
            .map(|m| {
                m.node_memberships
                    .iter()
                    .map(|i| i.storage_key.clone())
                    .collect()
            })
            .unwrap_or_default();
        let expected_after_em: BTreeSet<String> = manifest
            .after
            .as_ref()
            .map(|m| {
                m.edge_memberships
                    .iter()
                    .map(|i| i.storage_key.clone())
                    .collect()
            })
            .unwrap_or_default();
        let expected_after_bm: BTreeSet<String> = manifest
            .after
            .as_ref()
            .map(|m| {
                m.backlink_memberships
                    .iter()
                    .map(|i| i.storage_key.clone())
                    .collect()
            })
            .unwrap_or_default();
        let expected_after_idx: BTreeSet<String> = manifest
            .after
            .as_ref()
            .map(|m| {
                m.recall_indexes
                    .iter()
                    .map(|i| i.storage_key.clone())
                    .collect()
            })
            .unwrap_or_default();
        for (ns, expected) in [
            (MEMORY_GRAPH_REVISION_NAMESPACE, expected_after_rev),
            (MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE, expected_after_nm),
            (MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE, expected_after_em),
            (
                MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE,
                expected_after_bm,
            ),
            (MEMORY_GRAPH_INDEX_NAMESPACE, expected_after_idx),
        ] {
            if scoped_graph_after_keys(snap, &overlay, ns, &scope_digest)? != expected {
                return Err(Error::config(
                    GRAPH_POST_IMAGE_STAGE,
                    format!("graph after-state {ns} keys do not exactly match the manifest"),
                ));
            }
        }

        let mut revision_keys = BTreeSet::new();
        let mut node_m_keys = BTreeSet::new();
        let mut edge_m_keys = BTreeSet::new();
        let mut backlink_m_keys = BTreeSet::new();
        let mut index_keys = BTreeSet::new();
        for m in manifest.before.iter().chain(manifest.after.iter()) {
            revision_keys.insert(m.revision.storage_key.clone());
            node_m_keys.extend(m.node_memberships.iter().map(|i| i.storage_key.clone()));
            edge_m_keys.extend(m.edge_memberships.iter().map(|i| i.storage_key.clone()));
            backlink_m_keys.extend(m.backlink_memberships.iter().map(|i| i.storage_key.clone()));
            index_keys.extend(m.recall_indexes.iter().map(|i| i.storage_key.clone()));
        }
        revision_keys.extend(scoped_graph_after_keys(
            snap,
            &overlay,
            MEMORY_GRAPH_REVISION_NAMESPACE,
            &scope_digest,
        )?);
        node_m_keys.extend(scoped_graph_after_keys(
            snap,
            &overlay,
            MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE,
            &scope_digest,
        )?);
        edge_m_keys.extend(scoped_graph_after_keys(
            snap,
            &overlay,
            MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE,
            &scope_digest,
        )?);
        backlink_m_keys.extend(scoped_graph_after_keys(
            snap,
            &overlay,
            MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE,
            &scope_digest,
        )?);
        index_keys.extend(scoped_graph_after_keys(
            snap,
            &overlay,
            MEMORY_GRAPH_INDEX_NAMESPACE,
            &scope_digest,
        )?);

        if graph_touched_in_scope
            && batch_graph_scope_keys(batch, MEMORY_GRAPH_REVISION_NAMESPACE, &scope_digest)
                != revision_keys
        {
            return Err(Error::config(
                GRAPH_POST_IMAGE_STAGE,
                "graph revision mutations must exactly match the scope manifest closure",
            ));
        }
        node_m_keys.extend(batch_graph_scope_keys(
            batch,
            MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE,
            &scope_digest,
        ));
        edge_m_keys.extend(batch_graph_scope_keys(
            batch,
            MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE,
            &scope_digest,
        ));
        backlink_m_keys.extend(batch_graph_scope_keys(
            batch,
            MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE,
            &scope_digest,
        ));
        index_keys.extend(batch_graph_scope_keys(
            batch,
            MEMORY_GRAPH_INDEX_NAMESPACE,
            &scope_digest,
        ));

        if revision_keys.len() != 1 {
            return Err(Error::config(
                GRAPH_POST_IMAGE_STAGE,
                "graph closure must resolve to exactly one revision key",
            ));
        }
        let rev_key = revision_keys.into_iter().next().expect("checked len == 1");
        let revision = governed_image::<MemoryGraphRevisionDoc>(
            snap,
            &overlay,
            MEMORY_GRAPH_REVISION_NAMESPACE,
            &rev_key,
            GRAPH_POST_IMAGE_STAGE,
            &mut read_keys,
        )?;
        let node_memberships = node_m_keys
            .into_iter()
            .map(|k| {
                governed_image::<MemoryGraphNodeMembership>(
                    snap,
                    &overlay,
                    MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE,
                    &k,
                    GRAPH_POST_IMAGE_STAGE,
                    &mut read_keys,
                )
            })
            .collect::<Result<Vec<_>>>()?;
        let edge_memberships = edge_m_keys
            .into_iter()
            .map(|k| {
                governed_image::<MemoryGraphEdgeMembership>(
                    snap,
                    &overlay,
                    MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE,
                    &k,
                    GRAPH_POST_IMAGE_STAGE,
                    &mut read_keys,
                )
            })
            .collect::<Result<Vec<_>>>()?;
        let backlink_memberships = backlink_m_keys
            .into_iter()
            .map(|k| {
                governed_image::<MemoryGraphBacklinkMembership>(
                    snap,
                    &overlay,
                    MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE,
                    &k,
                    GRAPH_POST_IMAGE_STAGE,
                    &mut read_keys,
                )
            })
            .collect::<Result<Vec<_>>>()?;
        let indexes = index_keys
            .into_iter()
            .map(|k| {
                governed_image::<MemoryGraphRecallIndexDoc>(
                    snap,
                    &overlay,
                    MEMORY_GRAPH_INDEX_NAMESPACE,
                    &k,
                    GRAPH_POST_IMAGE_STAGE,
                    &mut read_keys,
                )
            })
            .collect::<Result<Vec<_>>>()?;

        let expected_nodes: BTreeSet<String> = node_memberships
            .iter()
            .filter_map(|i| i.after.as_ref().map(|v| v.document_key.clone()))
            .collect();
        let expected_edges: BTreeSet<String> = edge_memberships
            .iter()
            .filter_map(|i| i.after.as_ref().map(|v| v.document_key.clone()))
            .collect();
        let expected_backlinks: BTreeSet<String> = backlink_memberships
            .iter()
            .filter_map(|i| i.after.as_ref().map(|v| v.document_key.clone()))
            .collect();
        for (ns, expected) in [
            (MEMORY_GRAPH_NODE_NAMESPACE, expected_nodes),
            (MEMORY_GRAPH_EDGE_NAMESPACE, expected_edges),
            (MEMORY_GRAPH_BACKLINK_NAMESPACE, expected_backlinks),
        ] {
            if scoped_graph_after_keys(snap, &overlay, ns, &scope_digest)? != expected {
                return Err(Error::config(
                    GRAPH_POST_IMAGE_STAGE,
                    format!("graph after-state {ns} keys do not exactly match memberships"),
                ));
            }
        }

        let mut owner_refs = BTreeSet::new();
        for k in batch_keys_in_ns(batch, LONG_TERM_VERSION_MATERIAL_NAMESPACE) {
            let img = governed_image::<LongTermMemoryVersionMaterial>(
                snap,
                &overlay,
                LONG_TERM_VERSION_MATERIAL_NAMESPACE,
                &k,
                GRAPH_POST_IMAGE_STAGE,
                &mut read_keys,
            )?;
            if let Some(mat) = img.after.as_ref().or(img.before.as_ref()) {
                owner_refs.insert(mat.owner_ref.clone());
            }
        }
        for k in batch_keys_in_ns(batch, LONG_TERM_HEAD_MANIFEST_NAMESPACE) {
            let img = governed_image::<LongTermMemoryHeadManifest>(
                snap,
                &overlay,
                LONG_TERM_HEAD_MANIFEST_NAMESPACE,
                &k,
                GRAPH_POST_IMAGE_STAGE,
                &mut read_keys,
            )?;
            if let Some(h) = img.after.as_ref().or(img.before.as_ref()) {
                owner_refs.insert(h.owner_ref.clone());
            }
        }
        for k in batch_keys_in_ns(batch, GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE) {
            let img = governed_image::<GovernedEvidenceDocument>(
                snap,
                &overlay,
                GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE,
                &k,
                GRAPH_POST_IMAGE_STAGE,
                &mut read_keys,
            )?;
            if let Some(doc) = img.after.as_ref().or(img.before.as_ref()) {
                owner_refs.insert(GovernedMemoryOwnerRef::new(
                    GovernedMemoryOwnerPlane::EvidenceDocument,
                    doc.document_id.clone(),
                ));
            }
        }
        let mut node_keys =
            batch_graph_scope_keys(batch, MEMORY_GRAPH_NODE_NAMESPACE, &scope_digest);
        node_keys.extend(scoped_graph_after_keys(
            snap,
            &overlay,
            MEMORY_GRAPH_NODE_NAMESPACE,
            &scope_digest,
        )?);
        for m in &node_memberships {
            for v in m.before.iter().chain(m.after.iter()) {
                owner_refs.insert(v.owner_ref.clone());
            }
            if let Some(v) = m.after.as_ref().or(m.before.as_ref()) {
                node_keys.insert(v.document_key.clone());
            }
        }
        let mut edge_keys =
            batch_graph_scope_keys(batch, MEMORY_GRAPH_EDGE_NAMESPACE, &scope_digest);
        edge_keys.extend(scoped_graph_after_keys(
            snap,
            &overlay,
            MEMORY_GRAPH_EDGE_NAMESPACE,
            &scope_digest,
        )?);
        for m in &edge_memberships {
            if let Some(v) = m.after.as_ref().or(m.before.as_ref()) {
                edge_keys.insert(v.document_key.clone());
            }
        }
        let mut backlink_keys =
            batch_graph_scope_keys(batch, MEMORY_GRAPH_BACKLINK_NAMESPACE, &scope_digest);
        backlink_keys.extend(scoped_graph_after_keys(
            snap,
            &overlay,
            MEMORY_GRAPH_BACKLINK_NAMESPACE,
            &scope_digest,
        )?);
        for m in &backlink_memberships {
            if let Some(v) = m.after.as_ref().or(m.before.as_ref()) {
                backlink_keys.insert(v.document_key.clone());
            }
        }
        let nodes = node_keys
            .into_iter()
            .map(|k| {
                governed_image::<MemoryGraphNode>(
                    snap,
                    &overlay,
                    MEMORY_GRAPH_NODE_NAMESPACE,
                    &k,
                    GRAPH_POST_IMAGE_STAGE,
                    &mut read_keys,
                )
            })
            .collect::<Result<Vec<_>>>()?;
        let edges = edge_keys
            .into_iter()
            .map(|k| {
                governed_image::<MemoryGraphEdge>(
                    snap,
                    &overlay,
                    MEMORY_GRAPH_EDGE_NAMESPACE,
                    &k,
                    GRAPH_POST_IMAGE_STAGE,
                    &mut read_keys,
                )
            })
            .collect::<Result<Vec<_>>>()?;
        let backlinks = backlink_keys
            .into_iter()
            .map(|k| {
                governed_image::<EvidenceBacklink>(
                    snap,
                    &overlay,
                    MEMORY_GRAPH_BACKLINK_NAMESPACE,
                    &k,
                    GRAPH_POST_IMAGE_STAGE,
                    &mut read_keys,
                )
            })
            .collect::<Result<Vec<_>>>()?;

        let ev_manifest_key =
            governed_evidence_source_claim_manifest_key(memory_space_id, subject_id)?;
        let ev_manifest = governed_image::<GovernedEvidenceSourceClaimManifest>(
            snap,
            &overlay,
            GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE,
            &ev_manifest_key,
            GRAPH_POST_IMAGE_STAGE,
            &mut read_keys,
        )?;
        let mut long_term_owners = Vec::new();
        let mut evidence_document_owners = Vec::new();
        let mut untouched_evidence_owners = Vec::new();
        let mut source_availability_by_owner = BTreeMap::new();
        for owner_ref in owner_refs {
            match owner_ref.owner_plane {
                GovernedMemoryOwnerPlane::LongTerm => {
                    let img = resolve_ltm_material_image(
                        snap,
                        &overlay,
                        memory_space_id,
                        &owner_ref,
                        GRAPH_POST_IMAGE_STAGE,
                        &mut read_keys,
                    )?;
                    if let Some(mat) = &img.after {
                        for src in &mat.governed_content.transcript_sources {
                            if let Some(subj) = src.subject_id.as_deref() {
                                if let Ok(conv) = ConversationKey::new(
                                    &src.memory_space_id,
                                    &src.channel_id,
                                    &src.conversation_id,
                                ) {
                                    read_keys.insert((
                                        CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
                                        TranscriptTurnHeader::storage_key_for(
                                            &conv,
                                            subj,
                                            &src.turn_id,
                                        ),
                                    ));
                                }
                            }
                        }
                        let projected = project_long_term_evidence_in_overlay(snap, &overlay, mat)?;
                        let avail: BTreeMap<String, bool> = mat
                            .governed_content
                            .transcript_sources
                            .iter()
                            .map(|src| {
                                (
                                    src.display_citation(),
                                    projected.transcript_sources.contains(src),
                                )
                            })
                            .collect();
                        source_availability_by_owner.insert(mat.owner_ref.clone(), avail);
                    }
                    long_term_owners.push(img);
                }
                GovernedMemoryOwnerPlane::EvidenceDocument => {
                    let key = scoped_governed_evidence_document_key(
                        memory_space_id,
                        &owner_ref.owner_id,
                    )?;
                    let img = governed_image::<GovernedEvidenceDocument>(
                        snap,
                        &overlay,
                        GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE,
                        &key,
                        GRAPH_POST_IMAGE_STAGE,
                        &mut read_keys,
                    )?;
                    if img.before.is_some() || img.after.is_some() {
                        evidence_document_owners.push(img);
                    } else if let (Some(bm), Some(am)) =
                        (ev_manifest.before.as_ref(), ev_manifest.after.as_ref())
                    {
                        if bm.memory_space_id == memory_space_id
                            && bm.mounted_subject_id == subject_id
                            && am.memory_space_id == memory_space_id
                            && am.mounted_subject_id == subject_id
                        {
                            if let (Some(bb), Some(ab)) =
                                (bm.binding_for_owner(&key), am.binding_for_owner(&key))
                            {
                                if bb == ab
                                    && bb.document_id == owner_ref.owner_id
                                    && bb.validate().is_ok()
                                {
                                    untouched_evidence_owners.push(
                                        MemoryGraphUntouchedEvidenceOwner {
                                            owner_ref: owner_ref.clone(),
                                            owner_revision: bb.owner_revision,
                                            projection_visible: bb
                                                .privacy
                                                .projection_content_allowed(),
                                        },
                                    );
                                    continue;
                                }
                            }
                        }
                        evidence_document_owners.push(img);
                    } else {
                        evidence_document_owners.push(img);
                    }
                }
                _ => {
                    return Err(Error::config(
                        GRAPH_POST_IMAGE_STAGE,
                        format!(
                            "unsupported governed graph owner plane {}",
                            owner_ref.owner_plane.as_str()
                        ),
                    ));
                }
            }
        }

        let sources_by_node: BTreeMap<&str, &BTreeMap<String, bool>> = node_memberships
            .iter()
            .filter_map(|i| i.after.as_ref())
            .filter_map(|m| {
                source_availability_by_owner
                    .get(&m.owner_ref)
                    .map(|src| (m.node_id.as_str(), src))
            })
            .collect();
        for node in nodes.iter().filter_map(|i| i.after.as_ref()) {
            if let Some(sources) = sources_by_node.get(node.node_id.as_str()) {
                if node
                    .evidence_refs
                    .iter()
                    .any(|r| r.starts_with("transcript:") && sources.get(r) != Some(&true))
                {
                    return Err(Error::config(
                        GRAPH_SOURCE_STAGE,
                        "node evidence has no available exact owner source",
                    ));
                }
            }
        }
        for edge in edges.iter().filter_map(|i| i.after.as_ref()) {
            for r in edge
                .evidence_refs
                .iter()
                .filter(|r| r.starts_with("transcript:"))
            {
                let statuses: Vec<bool> = [&edge.from_node_id, &edge.to_node_id]
                    .iter()
                    .filter_map(|id| sources_by_node.get(id.as_str()))
                    .filter_map(|s| s.get(r))
                    .copied()
                    .collect();
                if statuses.contains(&false) || (!sources_by_node.is_empty() && statuses.is_empty())
                {
                    return Err(Error::config(
                        GRAPH_SOURCE_STAGE,
                        "edge evidence has no available exact owner source",
                    ));
                }
            }
        }
        let referenced: BTreeSet<&str> = nodes
            .iter()
            .filter_map(|i| i.after.as_ref())
            .flat_map(|n| n.evidence_refs.iter().map(String::as_str))
            .chain(
                edges
                    .iter()
                    .filter_map(|i| i.after.as_ref())
                    .flat_map(|e| e.evidence_refs.iter().map(String::as_str)),
            )
            .collect();
        if backlinks.iter().filter_map(|i| i.after.as_ref()).any(|b| {
            b.source_id.starts_with("transcript:") && !referenced.contains(b.source_id.as_str())
        }) {
            return Err(Error::config(
                GRAPH_SOURCE_STAGE,
                "orphan transcript backlink has no governed consumer",
            ));
        }

        let closure = MemoryGraphPostImageClosure {
            memory_space_id: memory_space_id.to_string(),
            long_term_owner_id: memory_space_id.to_string(),
            mounted_subject_id: subject_id.to_string(),
            allow_missing_before_owners: graph_repair_authorized,
            validate_transition_successors: true,
            long_term_owners,
            evidence_document_owners,
            untouched_evidence_owners,
            manifest,
            revision,
            node_memberships,
            edge_memberships,
            backlink_memberships,
            indexes,
            nodes,
            edges,
            backlinks,
        };
        ensure_post_image_validation(
            GRAPH_POST_IMAGE_STAGE,
            validate_memory_graph_post_image(&closure),
        )?;
    }

    verify_graph_mutations_covered(
        batch,
        &manifest_keys,
        &validated_scope_digests,
        GRAPH_POST_IMAGE_STAGE,
    )?;
    pin_graph_read_keys(snap, batch, read_keys, GRAPH_POST_IMAGE_STAGE)?;
    Ok(())
}
