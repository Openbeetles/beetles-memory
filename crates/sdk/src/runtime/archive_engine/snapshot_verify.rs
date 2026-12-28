//! Zero-copy `SnapshotRefView` and bounded snapshot-backed archive closure verification
//! (recall, perception, transcript domain, reverse orphan detection, and open-turn ban).

use std::collections::{BTreeMap, BTreeSet};

use bm_core::memory::{
    scoped_memory_facet_owner_storage_key, ConversationCatalogHead, GovernedMemoryOwnerPlane,
    LongTermMemoryVersionScopeManifest, MemoryFacetIndexManifest, MemoryGraphBacklinkMembership,
    MemoryGraphEdgeMembership, MemoryGraphNodeMembership, MemoryGraphScopeManifest,
    TranscriptTurnHeader, LONG_TERM_CONTROL_AUDIT_NAMESPACE, LONG_TERM_CONTROL_REVISION_NAMESPACE,
    LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE, LONG_TERM_GOVERNANCE_POLICY_NAMESPACE,
    MEMORY_FACET_INDEX_NAMESPACE, MEMORY_FACET_POSTING_NAMESPACE,
    MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE, MEMORY_GRAPH_BACKLINK_NAMESPACE,
    MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE, MEMORY_GRAPH_EDGE_NAMESPACE,
    MEMORY_GRAPH_INDEX_NAMESPACE, MEMORY_GRAPH_MANIFEST_NAMESPACE,
    MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE, MEMORY_GRAPH_NODE_NAMESPACE,
    MEMORY_GRAPH_REVISION_NAMESPACE,
};
use bm_core::{Error, Result};
use serde_json::Value;

use crate::ops::MemoryArchiveScope;
use crate::runtime::perception_store::archive_and_verify::PerceptionDomainVerifier;
use crate::runtime::recall_store::index::{
    ContinuityCapsuleScopeIndex, TypedRecallIndex, CONTINUITY_CAPSULE_SCOPE_INDEX_NAMESPACE,
};
use crate::runtime::recall_store::manifests::{
    ControlPlaneScopeManifest, GovernedEvidenceSourceClaimManifest,
    CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE, GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE,
    GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE, GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE,
};
use crate::runtime::recall_store::verify::RecallDomainVerifier;
use crate::runtime::recall_store::{
    LONG_TERM_HEAD_MANIFEST_NAMESPACE, LONG_TERM_VERSION_MATERIAL_NAMESPACE,
    LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE,
};
use crate::runtime::transcript_store::maintenance::TranscriptDomainMaintenanceHook;
use crate::storage::backend::{DomainMaintenanceHook, StorageSnapshot};
use crate::storage::config::StoreCapacityBudget;
use crate::storage::schema::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE;
use crate::storage::transcript_index::{
    CatalogWindowQuery, MessageIndexWindowHit, MessageIndexWindowQuery,
};
use crate::storage::types::{MemoryStoreEvent, StoreSnapshot};

const STAGE: &str = "store_scoped_projection";

/// Zero-copy read-only [`StorageSnapshot`] adapter over an in-memory [`StoreSnapshot`],
/// optionally falling back to a live snapshot for lazy blob reads during streaming export.
pub(crate) struct SnapshotRefView<'a> {
    snapshot: &'a StoreSnapshot,
    blob_fallback: Option<(&'a dyn StorageSnapshot, &'a BTreeSet<(String, String)>)>,
}

impl<'a> SnapshotRefView<'a> {
    pub(crate) fn new(snapshot: &'a StoreSnapshot) -> Self {
        Self {
            snapshot,
            blob_fallback: None,
        }
    }

    pub(crate) fn with_blob_fallback(
        snapshot: &'a StoreSnapshot,
        blob_fallback: &'a dyn StorageSnapshot,
        allowed_blobs: &'a BTreeSet<(String, String)>,
    ) -> Self {
        Self {
            snapshot,
            blob_fallback: Some((blob_fallback, allowed_blobs)),
        }
    }
}

impl StorageSnapshot for SnapshotRefView<'_> {
    fn get_json(&self, namespace: &str, key: &str) -> Result<Option<Value>> {
        Ok(self
            .snapshot
            .json
            .get(namespace)
            .and_then(|m| m.get(key))
            .cloned())
    }

    fn list_json_prefix(&self, namespace: &str, prefix: &str) -> Result<Vec<(String, Value)>> {
        let Some(map) = self.snapshot.json.get(namespace) else {
            return Ok(Vec::new());
        };
        Ok(map
            .iter()
            .filter(|(k, _)| k.starts_with(prefix))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect())
    }

    fn list_json_range(
        &self,
        namespace: &str,
        start_inclusive: &str,
        end_inclusive: &str,
    ) -> Result<Vec<(String, Value)>> {
        let Some(map) = self.snapshot.json.get(namespace) else {
            return Ok(Vec::new());
        };
        Ok(map
            .range(start_inclusive.to_string()..=end_inclusive.to_string())
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect())
    }

    fn list_json_keys_prefix_window(
        &self,
        namespace: &str,
        prefix: &str,
        after_key: Option<&str>,
        limit: usize,
    ) -> Result<Vec<String>> {
        let Some(map) = self.snapshot.json.get(namespace) else {
            return Ok(Vec::new());
        };
        Ok(map
            .keys()
            .filter(|k| k.starts_with(prefix) && after_key.is_none_or(|a| k.as_str() > a))
            .take(limit)
            .cloned()
            .collect())
    }

    fn count_json_prefix(&self, namespace: &str, prefix: &str) -> Result<usize> {
        let Some(map) = self.snapshot.json.get(namespace) else {
            return Ok(0);
        };
        Ok(map.keys().filter(|k| k.starts_with(prefix)).count())
    }

    fn query_catalog_window(
        &self,
        _query: &CatalogWindowQuery<'_>,
    ) -> Result<Vec<(String, ConversationCatalogHead)>> {
        Ok(Vec::new())
    }

    fn query_message_index_window(
        &self,
        _query: &MessageIndexWindowQuery<'_>,
    ) -> Result<Vec<MessageIndexWindowHit>> {
        Ok(Vec::new())
    }

    fn get_blob(&self, namespace: &str, key: &str) -> Result<Option<Vec<u8>>> {
        if let Some(bytes) = self.snapshot.blobs.get(namespace).and_then(|m| m.get(key)) {
            return Ok(Some(bytes.clone()));
        }
        if let Some((fallback, allowed)) = self.blob_fallback {
            if allowed.contains(&(namespace.to_string(), key.to_string())) {
                return fallback.get_blob(namespace, key);
            }
        }
        Ok(None)
    }

    fn list_blob_keys_prefix(&self, namespace: &str, prefix: &str) -> Result<Vec<String>> {
        if let Some(map) = self.snapshot.blobs.get(namespace) {
            let keys: Vec<String> = map
                .keys()
                .filter(|k| k.starts_with(prefix))
                .cloned()
                .collect();
            if !keys.is_empty() || self.blob_fallback.is_none() {
                return Ok(keys);
            }
        }
        if let Some((fallback, allowed)) = self.blob_fallback {
            let keys = fallback.list_blob_keys_prefix(namespace, prefix)?;
            return Ok(keys
                .into_iter()
                .filter(|k| allowed.contains(&(namespace.to_string(), k.clone())))
                .collect());
        }
        Ok(Vec::new())
    }

    fn read_events(&self) -> Result<Vec<MemoryStoreEvent>> {
        Ok(self.snapshot.events.clone())
    }

    fn export_snapshot(&self) -> Result<StoreSnapshot> {
        Ok(self.snapshot.clone())
    }

    fn generation(&self) -> Result<u64> {
        Ok(0)
    }
}

fn reject_first_finding(
    findings: Vec<crate::storage::error::SqliteVerificationFinding>,
) -> Result<()> {
    if let Some(first) = findings.first() {
        return Err(Error::config(
            STAGE,
            format!(
                "governed closure invalid: {} in {}",
                first.stage,
                first.namespace.as_deref().unwrap_or("store")
            ),
        ));
    }
    Ok(())
}

fn parse_doc<T: serde::de::DeserializeOwned>(ns: &str, key: &str, value: Value) -> Result<T> {
    bm_core::compact_runtime::json::from_value(value)
        .map_err(|e| Error::config(STAGE, format!("invalid {ns}/{key}: {e}")))
}

/// Validates perception, recall, transcript, open-turn ban, and reverse orphan closure
/// directly against a [`StorageSnapshot`] with bounded RAM usage.
pub(crate) fn validate_scoped_governed_closure_in_snapshot(
    snap: &dyn StorageSnapshot,
    scope: &MemoryArchiveScope,
    capacity: StoreCapacityBudget,
) -> Result<()> {
    let _ = capacity;
    // 1. Perception domain verification (lazy blob reads via snapshot).
    reject_first_finding(PerceptionDomainVerifier.verify_domain(snap)?)?;
    // 2. Recall domain forward verification.
    reject_first_finding(RecallDomainVerifier.verify_domain(snap)?)?;
    // 3. Reject open turns unconditionally (archives must contain only settled turns).
    reject_open_turns_in_snapshot(snap)?;
    // 4. Reverse orphan detection across evidence, long-term, control, graph, facet, and capsules.
    if scope.mounted_subject_id().is_some() {
        verify_reverse_orphans_in_snapshot(snap)?;
    }
    // 5. Transcript domain verification (only when transcript records/manifests exist).
    //    Archives exclude local-only query keyrings, so enforce absence instead of presence.
    if has_any_transcript_state(snap)? {
        reject_first_finding(
            TranscriptDomainMaintenanceHook.verify_archive_transcript_domain(snap)?,
        )?;
    }
    Ok(())
}

fn has_any_transcript_state(snap: &dyn StorageSnapshot) -> Result<bool> {
    for ns in [
        CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
        crate::runtime::recall_store::index::CONVERSATION_RECALL_MANIFEST_NAMESPACE,
        crate::runtime::recall_store::index::CONVERSATION_TRANSCRIPT_PAGE_NAMESPACE,
    ] {
        if !snap
            .list_json_keys_prefix_window(ns, "", None, 1)?
            .is_empty()
        {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(crate) fn reject_open_turns_in_snapshot(snap: &dyn StorageSnapshot) -> Result<()> {
    let mut after: Option<String> = None;
    loop {
        let keys = snap.list_json_keys_prefix_window(
            CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
            "",
            after.as_deref(),
            128,
        )?;
        if keys.is_empty() {
            break;
        }
        let batch = snap.get_json_batch(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &keys)?;
        for (k, v) in batch {
            let header: TranscriptTurnHeader =
                parse_doc(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &k, v)?;
            if header.turn_phase.is_open() {
                return Err(Error::config_code(STAGE, "open_turn_forbidden_in_archive"));
            }
        }
        after = keys.last().cloned();
        if keys.len() < 128 {
            break;
        }
    }
    Ok(())
}

fn verify_reverse_orphans_in_snapshot(snap: &dyn StorageSnapshot) -> Result<()> {
    // Evidence documents & source refs must be covered by claim manifests.
    let mut bound_ev_owners = BTreeSet::new();
    let mut bound_ev_claims = BTreeSet::new();
    for (k, v) in snap.list_json_prefix(GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE, "")? {
        let m: GovernedEvidenceSourceClaimManifest =
            parse_doc(GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE, &k, v)?;
        for ok in m.owner_keys {
            bound_ev_owners.insert(ok);
        }
        for ck in m.claim_keys {
            bound_ev_claims.insert(ck);
        }
    }
    for k in list_all_keys(snap, GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE)? {
        if !bound_ev_owners.contains(&k) {
            return Err(Error::config(
                STAGE,
                format!("orphan governed evidence document {k}"),
            ));
        }
    }
    for k in list_all_keys(snap, GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE)? {
        if !bound_ev_claims.contains(&k) {
            return Err(Error::config(
                STAGE,
                format!("orphan governed evidence source ref {k}"),
            ));
        }
    }

    // Long-term heads & materials must be covered by scope manifests.
    let mut bound_lt_heads = BTreeSet::new();
    let mut bound_lt_mats = BTreeSet::new();
    for (k, v) in snap.list_json_prefix(LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE, "")? {
        let m: LongTermMemoryVersionScopeManifest =
            parse_doc(LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE, &k, v)?;
        for h in m.head_bindings {
            if let Some(hv) =
                snap.get_json(LONG_TERM_HEAD_MANIFEST_NAMESPACE, &h.head_physical_key)?
            {
                let head: bm_core::memory::LongTermMemoryHeadManifest =
                    parse_doc(LONG_TERM_HEAD_MANIFEST_NAMESPACE, &h.head_physical_key, hv)?;
                for ret in head.retained_revision_digests {
                    let mat_key = bm_core::memory::long_term_version_material_key(
                        &head.memory_space_id,
                        &head.factual_owner_id,
                        &head.owner_ref,
                        ret.owner_revision,
                    )
                    .map_err(|e| Error::config(STAGE, format!("{e:?}")))?;
                    bound_lt_mats.insert(mat_key);
                }
            }
            bound_lt_heads.insert(h.head_physical_key);
        }
    }
    for k in list_all_keys(snap, LONG_TERM_HEAD_MANIFEST_NAMESPACE)? {
        if !bound_lt_heads.contains(&k) {
            return Err(Error::config(
                STAGE,
                format!("orphan long-term head manifest {k}"),
            ));
        }
    }
    for k in list_all_keys(snap, LONG_TERM_VERSION_MATERIAL_NAMESPACE)? {
        if !bound_lt_mats.contains(&k) {
            return Err(Error::config(
                STAGE,
                format!("orphan long-term version material {k}"),
            ));
        }
    }

    // Control-plane docs must be covered by control_plane_scope_manifests.
    let mut bound_ctrl = BTreeSet::new();
    for (k, v) in snap.list_json_prefix(CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE, "")? {
        let m: ControlPlaneScopeManifest =
            parse_doc(CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE, &k, v)?;
        for e in m.entries {
            bound_ctrl.insert((e.namespace, e.key));
        }
    }
    for ns in [
        LONG_TERM_CONTROL_REVISION_NAMESPACE,
        LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
        LONG_TERM_GOVERNANCE_POLICY_NAMESPACE,
        LONG_TERM_CONTROL_AUDIT_NAMESPACE,
    ] {
        for k in list_all_keys(snap, ns)? {
            if !bound_ctrl.contains(&(ns.to_string(), k.clone())) {
                return Err(Error::config(
                    STAGE,
                    format!("orphan control-plane document {ns}/{k}"),
                ));
            }
        }
    }

    // Memory graph docs must be covered by graph scope manifest.
    let mut bound_graph: BTreeMap<&'static str, BTreeSet<String>> = BTreeMap::new();
    for (k, v) in snap.list_json_prefix(MEMORY_GRAPH_MANIFEST_NAMESPACE, "")? {
        let m: MemoryGraphScopeManifest = parse_doc(MEMORY_GRAPH_MANIFEST_NAMESPACE, &k, v)?;
        bound_graph
            .entry(MEMORY_GRAPH_REVISION_NAMESPACE)
            .or_default()
            .insert(m.revision.storage_key);
        for d in m.node_memberships {
            if let Some(mv) =
                snap.get_json(MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE, &d.storage_key)?
            {
                let doc: MemoryGraphNodeMembership =
                    parse_doc(MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE, &d.storage_key, mv)?;
                bound_graph
                    .entry(MEMORY_GRAPH_NODE_NAMESPACE)
                    .or_default()
                    .insert(doc.document_key);
            }
            bound_graph
                .entry(MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE)
                .or_default()
                .insert(d.storage_key);
        }
        for d in m.edge_memberships {
            if let Some(mv) =
                snap.get_json(MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE, &d.storage_key)?
            {
                let doc: MemoryGraphEdgeMembership =
                    parse_doc(MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE, &d.storage_key, mv)?;
                bound_graph
                    .entry(MEMORY_GRAPH_EDGE_NAMESPACE)
                    .or_default()
                    .insert(doc.document_key);
            }
            bound_graph
                .entry(MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE)
                .or_default()
                .insert(d.storage_key);
        }
        for d in m.backlink_memberships {
            if let Some(mv) =
                snap.get_json(MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE, &d.storage_key)?
            {
                let doc: MemoryGraphBacklinkMembership = parse_doc(
                    MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE,
                    &d.storage_key,
                    mv,
                )?;
                bound_graph
                    .entry(MEMORY_GRAPH_BACKLINK_NAMESPACE)
                    .or_default()
                    .insert(doc.document_key);
            }
            bound_graph
                .entry(MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE)
                .or_default()
                .insert(d.storage_key);
        }
        for d in m.recall_indexes {
            bound_graph
                .entry(MEMORY_GRAPH_INDEX_NAMESPACE)
                .or_default()
                .insert(d.storage_key);
        }
    }
    for ns in [
        MEMORY_GRAPH_NODE_NAMESPACE,
        MEMORY_GRAPH_EDGE_NAMESPACE,
        MEMORY_GRAPH_BACKLINK_NAMESPACE,
        MEMORY_GRAPH_INDEX_NAMESPACE,
        MEMORY_GRAPH_REVISION_NAMESPACE,
        MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE,
        MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE,
        MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE,
    ] {
        let allowed = bound_graph.get(ns);
        for k in list_all_keys(snap, ns)? {
            if !allowed.is_some_and(|set| set.contains(&k)) {
                return Err(Error::config(
                    STAGE,
                    format!("orphan memory graph document {ns}/{k}"),
                ));
            }
        }
    }

    // Facet indexes & postings must be covered by owner-lane facet manifests.
    let mut bound_facet_owners = BTreeSet::new();
    let mut bound_facet_postings = BTreeSet::new();
    for (k, v) in snap.list_json_prefix(MEMORY_FACET_POSTING_NAMESPACE, "")? {
        if v.get("posting_revisions").is_some() {
            let m: MemoryFacetIndexManifest = parse_doc(MEMORY_FACET_POSTING_NAMESPACE, &k, v)?;
            bound_facet_postings.insert(k);
            for p in m.posting_revisions {
                bound_facet_postings.insert(p.posting_key);
            }
            for ov in m.owner_versions {
                let expected_plane = match ov.owner_ref.owner_plane {
                    GovernedMemoryOwnerPlane::LongTerm
                    | GovernedMemoryOwnerPlane::EvidenceDocument => &m.subject_id,
                    _ => {
                        return Err(Error::config(
                            STAGE,
                            "unsupported facet owner plane in manifest",
                        ));
                    }
                };
                let fk = scoped_memory_facet_owner_storage_key(
                    &m.memory_space_id,
                    expected_plane,
                    &ov.owner_ref,
                )
                .map_err(|e| Error::config(STAGE, format!("{e:?}")))?;
                bound_facet_owners.insert(fk);
            }
        }
    }
    super::closure_rebuild::collect_active_owner_facet_keys(snap, STAGE, &mut bound_facet_owners)?;
    for k in list_all_keys(snap, MEMORY_FACET_INDEX_NAMESPACE)? {
        if !bound_facet_owners.contains(&k) {
            return Err(Error::config(
                STAGE,
                format!("orphan memory facet index {k}"),
            ));
        }
    }
    for k in list_all_keys(snap, MEMORY_FACET_POSTING_NAMESPACE)? {
        if !bound_facet_postings.contains(&k) {
            return Err(Error::config(
                STAGE,
                format!("orphan memory facet posting {k}"),
            ));
        }
    }

    // Continuity capsules must be covered by ContinuityCapsuleScopeIndex.
    let mut bound_capsules = BTreeSet::new();
    for (k, v) in snap.list_json_prefix(CONTINUITY_CAPSULE_SCOPE_INDEX_NAMESPACE, "")? {
        let idx: ContinuityCapsuleScopeIndex =
            parse_doc(CONTINUITY_CAPSULE_SCOPE_INDEX_NAMESPACE, &k, v)?;
        for e in idx.entries() {
            if e.namespace == "continuity_capsule" {
                bound_capsules.insert(e.key.clone());
            }
        }
    }
    for k in list_all_keys(snap, "continuity_capsule")? {
        if !bound_capsules.contains(&k) {
            return Err(Error::config(STAGE, "capsule_missing_from_scope_index"));
        }
    }
    Ok(())
}

fn list_all_keys(snap: &dyn StorageSnapshot, namespace: &str) -> Result<Vec<String>> {
    let mut out = Vec::new();
    let mut after: Option<String> = None;
    loop {
        let page = snap.list_json_keys_prefix_window(namespace, "", after.as_deref(), 256)?;
        if page.is_empty() {
            break;
        }
        after = page.last().cloned();
        let done = page.len() < 256;
        out.extend(page);
        if done {
            break;
        }
    }
    Ok(out)
}

/// Validates a staged SQLite database directly via [`StorageSnapshot`] with bounded RAM:
/// excludes locally-bootstrapped `subject_authority`, forbids keyring/live-visual-auth,
/// verifies per-document privacy & public procedural boundaries, checks blob owners lazily,
/// checks scope ownership for non-huge namespaces, and runs full governed closure checks.
pub(crate) fn validate_admitted_stream_in_snapshot(
    snap: &dyn StorageSnapshot,
    scope: &MemoryArchiveScope,
    policy: crate::ops::MemorySpacePrivateMaterialPolicy,
    capacity: StoreCapacityBudget,
) -> Result<()> {
    use sha2::{Digest, Sha256};

    use crate::runtime::perception_store::episodes::scoped_visual_media_owners;
    use crate::runtime::perception_store::{
        PERCEPTION_EPISODE_NAMESPACE, PERCEPTION_MEDIA_NAMESPACE,
        PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE,
    };
    use crate::runtime::transcript_store::catalog_state::scoped_transcript_blob_owners;
    use crate::runtime::transcript_store::keys::is_valid_transcript_blob_key;
    use crate::storage::schema::{
        archive_blob_namespaces, archive_json_namespaces, lookup_json_namespace,
        CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE, CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE,
        SUBJECT_AUTHORITY_NAMESPACE, TRANSCRIPT_QUERY_KEYRING_NAMESPACE,
    };

    if !snap
        .list_json_keys_prefix_window(TRANSCRIPT_QUERY_KEYRING_NAMESPACE, "", None, 1)?
        .is_empty()
    {
        return Err(Error::config(
            STAGE,
            "typed memory-space stream must not carry transcript cursor authority",
        ));
    }
    if !snap
        .list_json_keys_prefix_window(PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE, "", None, 1)?
        .is_empty()
    {
        return Err(Error::config(
            STAGE,
            "a memory archive cannot install a live visual source authorization",
        ));
    }

    // 1. Collect manifest-bound dependency addresses so dependency-expanded rows without
    //    inline scope fields are recognized cleanly without loading transcript items in RAM.
    let mut manifest_bound = BTreeSet::<(String, String)>::new();
    for ns in [
        CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE,
        LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE,
        MEMORY_GRAPH_MANIFEST_NAMESPACE,
        bm_core::memory::MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE,
        bm_core::memory::MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE,
        bm_core::memory::MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE,
        MEMORY_FACET_POSTING_NAMESPACE,
        GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE,
        crate::runtime::recall_store::index::CONVERSATION_RECALL_MANIFEST_NAMESPACE,
        crate::runtime::recall_store::index::CONVERSATION_TRANSCRIPT_AUX_MANIFEST_NAMESPACE,
        crate::runtime::recall_store::index::ARCHIVE_RECALL_ADDRESS_NAMESPACE,
        CONTINUITY_CAPSULE_SCOPE_INDEX_NAMESPACE,
        crate::runtime::recall_store::index::ACTIVE_TASK_RUN_BY_CHAT_INDEX_NAMESPACE,
        crate::runtime::recall_store::index::TASK_LEARNING_BY_CHAT_INDEX_NAMESPACE,
    ] {
        for (k, v) in snap.list_json_prefix(ns, "")? {
            if super::scope_ownership::json_document_belongs_to_scope(ns, &k, &v, scope) {
                super::scope_ownership::expand_one_doc_dependencies(
                    ns,
                    &k,
                    &v,
                    scope,
                    capacity.kv_max_entries,
                    &mut manifest_bound,
                )?;
            }
        }
    }

    // 2. Check every JSON row's namespace eligibility, scope identity, and policy boundary in pages.
    let eligible: BTreeSet<&str> = archive_json_namespaces().collect();
    let include_private = policy.includes_private();
    for ns in &eligible {
        let mut after: Option<String> = None;
        loop {
            let keys = snap.list_json_keys_prefix_window(ns, "", after.as_deref(), 128)?;
            if keys.is_empty() {
                break;
            }
            let batch = snap.get_json_batch(ns, &keys)?;
            for (k, v) in batch {
                if !include_private
                    && lookup_json_namespace(ns)
                        .is_some_and(|s| s.archive_policy.is_private_only_namespace())
                {
                    return Err(Error::config_code(
                        STAGE,
                        "public_archive_contains_private_document",
                    ));
                }
                super::disclosure::validate_public_procedural_archive_doc(ns, &v)?;
                if !include_private
                    && super::disclosure::snapshot_doc_requires_private_export(ns, &v)
                {
                    return Err(Error::config_code(
                        STAGE,
                        "public_archive_contains_private_document",
                    ));
                }
                if !super::scope_ownership::json_document_belongs_to_scope(ns, &k, &v, scope)
                    && !manifest_bound.contains(&(ns.to_string(), k.clone()))
                {
                    return Err(Error::config(
                        STAGE,
                        format!("stream contains unowned or cross-scope document: {ns}/{k}"),
                    ));
                }
            }
            after = keys.last().cloned();
            if keys.len() < 128 {
                break;
            }
        }
    }
    // Reject any non-archive-eligible namespace except locally-bootstrapped subject_authority.
    for spec in crate::storage::schema::JSON_NAMESPACES {
        if spec.namespace == SUBJECT_AUTHORITY_NAMESPACE || eligible.contains(spec.namespace) {
            continue;
        }
        if !snap
            .list_json_keys_prefix_window(spec.namespace, "", None, 1)?
            .is_empty()
        {
            return Err(Error::config(
                STAGE,
                format!("stream contains forbidden namespace {}", spec.namespace),
            ));
        }
    }

    // 2. Verify blob namespace policy and lazy SHA-256 + byte_len ownership.
    let mut media_blob_keys = BTreeSet::new();
    let mut transcript_blob_keys = BTreeSet::new();
    for ns in archive_blob_namespaces() {
        let keys = snap.list_blob_keys_prefix(ns, "")?;
        if keys.is_empty() {
            continue;
        }
        if !include_private {
            return Err(Error::config_code(
                STAGE,
                "public_archive_contains_private_blob",
            ));
        }
        if ns == PERCEPTION_MEDIA_NAMESPACE {
            media_blob_keys.extend(keys);
        } else if ns == CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE {
            transcript_blob_keys.extend(keys);
        } else {
            return Err(Error::config(
                STAGE,
                format!("blob namespace {ns} is not allowed in governed archive"),
            ));
        }
    }
    if !media_blob_keys.is_empty() {
        let episodes = snap.list_json_prefix(PERCEPTION_EPISODE_NAMESPACE, "")?;
        let dependents = snap.list_json_prefix(
            crate::runtime::perception_store::PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE,
            "",
        )?;
        let flat: Vec<(&str, &str, &Value)> = episodes
            .iter()
            .map(|(k, v)| (PERCEPTION_EPISODE_NAMESPACE, k.as_str(), v))
            .chain(dependents.iter().map(|(k, v)| {
                (
                    crate::runtime::perception_store::PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE,
                    k.as_str(),
                    v,
                )
            }))
            .collect();
        let owners =
            scoped_visual_media_owners(scope.memory_space_id(), scope.mounted_subject_id(), &flat)?;
        if owners.len() != media_blob_keys.len() {
            return Err(Error::config(STAGE, "archive omits or adds a visual blob"));
        }
        for (k, owner) in owners {
            let bytes = snap
                .get_blob(PERCEPTION_MEDIA_NAMESPACE, &k)?
                .ok_or_else(|| Error::config(STAGE, "blob has no typed visual owner"))?;
            if bytes.len() != owner.byte_len
                || format!("sha256:{:x}", Sha256::digest(&bytes)) != owner.sha256
            {
                return Err(Error::config(
                    STAGE,
                    "visual media bytes differ from their typed owner",
                ));
            }
        }
    }
    if !transcript_blob_keys.is_empty() {
        let items: BTreeMap<String, Value> = snap
            .list_json_prefix(CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE, "")?
            .into_iter()
            .collect();
        let owners = scoped_transcript_blob_owners(&items)?;
        if owners.len() != transcript_blob_keys.len() {
            return Err(Error::config(
                STAGE,
                "archive omits or adds a transcript blob",
            ));
        }
        for (k, (byte_len, sha256)) in owners {
            let bytes = snap
                .get_blob(CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE, &k)?
                .ok_or_else(|| Error::config(STAGE, "blob has no typed transcript item owner"))?;
            if !is_valid_transcript_blob_key(&k)
                || bytes.len() as u64 != byte_len
                || format!("{:x}", Sha256::digest(&bytes)) != sha256
            {
                return Err(Error::config(
                    STAGE,
                    "transcript blob bytes differ from their typed item owner",
                ));
            }
        }
    }

    // 3. Full governed closure + orphan + open-turn + transcript domain checks on snapshot.
    validate_scoped_governed_closure_in_snapshot(snap, scope, capacity)
}
