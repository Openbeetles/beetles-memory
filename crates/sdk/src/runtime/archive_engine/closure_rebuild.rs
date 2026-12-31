//! Clean archive closure rebuilders & validators over `storage::types::StoreSnapshot`.
//! Zero legacy storage dependencies.

use std::collections::{BTreeMap, BTreeSet};

use bm_core::compact_runtime::CompactSortExt;
use bm_core::memory::{
    governed_evidence_source_ref_from_document, memory_facet_manifest_key,
    scoped_long_term_control_storage_key, scoped_memory_facet_owner_storage_key,
    validate_governed_evidence_source_ref, ControlEffectRef, GovernedEvidenceDocument,
    GovernedEvidenceSourceRef, GovernedMemoryOwnerPlane, GovernedMemoryOwnerRef,
    LongTermMemoryControlAuditEvent, LongTermMemoryControlRevision, LongTermMemoryHeadManifest,
    LongTermMemoryTombstone, LongTermMemoryVersionMaterial, LongTermMemoryVersionScopeManifest,
    LongTermMemoryVersionTransitionBinding, MemoryFacetIndexDoc, MemoryFacetIndexManifest,
    MemoryFacetOwnerVersion, MemoryFacetPostingDoc, MemoryFacetPostingRevision,
    VerifiedPurgedCrossOwnerSuccessor, LONG_TERM_CONTROL_AUDIT_NAMESPACE,
    LONG_TERM_CONTROL_REVISION_NAMESPACE, LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
    LONG_TERM_GOVERNANCE_POLICY_NAMESPACE, MEMORY_FACET_INDEX_NAMESPACE,
    MEMORY_FACET_POSTING_NAMESPACE,
};
use bm_core::{Error, Result};
use serde::Serialize;

use crate::ops::MemoryArchiveScope;
use crate::runtime::recall_store::manifests::{
    control_plane_scope_manifest_key, ControlPlaneScopeEntry, ControlPlaneScopeManifest,
    GovernedEvidenceOwnerClaimBinding, GovernedEvidenceSourceClaimManifest,
    CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE, GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE,
    GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE, GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE,
};
use crate::runtime::recall_store::{
    LONG_TERM_HEAD_MANIFEST_NAMESPACE, LONG_TERM_VERSION_MATERIAL_NAMESPACE,
    LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE,
};
use crate::storage::config::StoreCapacityBudget;
use crate::storage::types::StoreSnapshot;

const EXPORT_STAGE: &str = "memory_space_export";

pub(crate) fn insert_json(
    snapshot: &mut StoreSnapshot,
    ns: &str,
    key: String,
    value: impl Serialize,
) -> Result<()> {
    let encoded = bm_core::compact_runtime::json::to_value(value)
        .map_err(|e| Error::config(EXPORT_STAGE, e.to_string()))?;
    snapshot
        .json
        .entry(ns.to_string())
        .or_default()
        .insert(key, encoded);
    Ok(())
}

pub(super) fn ns_values<T: serde::de::DeserializeOwned>(
    snapshot: &StoreSnapshot,
    ns: &str,
) -> Result<Vec<(String, T)>> {
    let Some(map) = snapshot.json.get(ns) else {
        return Ok(Vec::new());
    };
    map.iter()
        .map(|(k, v)| {
            let parsed = bm_core::compact_runtime::json::from_value_ref(v)
                .map_err(|e| Error::config(EXPORT_STAGE, e.to_string()))?;
            Ok((k.clone(), parsed))
        })
        .collect()
}

pub(crate) fn governed_snapshot_owner_refs(
    snapshot: &StoreSnapshot,
) -> Result<BTreeSet<GovernedMemoryOwnerRef>> {
    let mut owners = BTreeSet::new();
    for (_, mat) in
        ns_values::<LongTermMemoryVersionMaterial>(snapshot, LONG_TERM_VERSION_MATERIAL_NAMESPACE)?
    {
        owners.insert(mat.owner_ref);
    }
    for (_, ev) in
        ns_values::<GovernedEvidenceDocument>(snapshot, GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE)?
    {
        owners.insert(GovernedMemoryOwnerRef::new(
            GovernedMemoryOwnerPlane::EvidenceDocument,
            ev.document_id,
        ));
    }
    Ok(owners)
}

pub(crate) fn rebuild_projected_long_term_private_closure(
    snapshot: &mut StoreSnapshot,
    memory_space_id: &str,
    max_scope_entries: usize,
    max_retained_revisions_per_owner: usize,
) -> Result<BTreeMap<String, BTreeSet<String>>> {
    let materials: Vec<(String, LongTermMemoryVersionMaterial)> =
        ns_values(snapshot, LONG_TERM_VERSION_MATERIAL_NAMESPACE)?;
    let tombstones: Vec<(String, LongTermMemoryTombstone)> =
        ns_values(snapshot, LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE)?;
    let revisions: Vec<(String, LongTermMemoryControlRevision)> =
        ns_values(snapshot, LONG_TERM_CONTROL_REVISION_NAMESPACE)?;
    let live_material_owners: BTreeSet<&GovernedMemoryOwnerRef> =
        materials.iter().map(|(_, m)| &m.owner_ref).collect();
    let privacy_changed_owners: BTreeSet<&GovernedMemoryOwnerRef> = revisions
        .iter()
        .filter(|(_, rev)| {
            rev.operation == bm_core::memory::LongTermControlOperation::ChangePrivacy
        })
        .map(|(_, rev)| &rev.transition.predecessor.owner_ref)
        .collect();
    let mut excluded: BTreeSet<GovernedMemoryOwnerRef> = materials
        .iter()
        .filter(|(_, m)| {
            !m.privacy_class.projection_content_allowed()
                || !m.governed_content.perception_sources.is_empty()
        })
        .map(|(_, m)| m.owner_ref.clone())
        .collect();
    for (_, t) in &tombstones {
        let owner_ref =
            GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, t.record_id.clone());
        let is_purged_with_privacy_change = matches!(
            t.operation,
            bm_core::memory::LongTermControlOperation::Delete
                | bm_core::memory::LongTermControlOperation::ForgetByQuery
        ) && !live_material_owners.contains(&owner_ref)
            && privacy_changed_owners.contains(&owner_ref);
        if !t.privacy_class.projection_content_allowed()
            || t.has_perception_sources
            || is_purged_with_privacy_change
        {
            excluded.insert(owner_ref);
        }
    }
    if excluded.is_empty() {
        return Ok(BTreeMap::new());
    }
    loop {
        let mut next = excluded.clone();
        for (_, rev) in &revisions {
            let pred = &rev.transition.predecessor.owner_ref;
            let succ = rev.transition.successor.as_ref().map(|s| &s.owner_ref);
            if excluded.contains(pred) || succ.is_some_and(|s| excluded.contains(s)) {
                next.insert(pred.clone());
                if let Some(s) = succ {
                    next.insert(s.clone());
                }
            }
        }
        if next == excluded {
            break;
        }
        excluded = next;
    }
    let roots: Vec<(String, LongTermMemoryVersionScopeManifest)> =
        ns_values(snapshot, LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE)?;
    if roots.len() != 1 {
        return Err(Error::config(
            EXPORT_STAGE,
            "private long-term owner closure requires exactly one typed source root",
        ));
    }
    let original_root = &roots[0].1;
    if original_root.memory_space_id != memory_space_id
        || original_root.factual_owner_id != memory_space_id
    {
        return Err(Error::config(
            EXPORT_STAGE,
            "long-term source root is outside the exact archive scope",
        ));
    }
    let mut removed = BTreeMap::<String, BTreeSet<String>>::new();
    let mark_removed = |removed: &mut BTreeMap<String, BTreeSet<String>>, ns: &str, k: &str| {
        removed
            .entry(ns.to_string())
            .or_default()
            .insert(k.to_string());
    };
    for (k, m) in materials {
        if excluded.contains(&m.owner_ref) {
            mark_removed(&mut removed, LONG_TERM_VERSION_MATERIAL_NAMESPACE, &k);
        }
    }
    for (k, v) in
        ns_values::<LongTermMemoryHeadManifest>(snapshot, LONG_TERM_HEAD_MANIFEST_NAMESPACE)?
    {
        if excluded.contains(&v.owner_ref) {
            mark_removed(&mut removed, LONG_TERM_HEAD_MANIFEST_NAMESPACE, &k);
        }
    }
    for (k, r) in revisions {
        if excluded.contains(&r.transition.predecessor.owner_ref)
            || r.transition
                .successor
                .as_ref()
                .is_some_and(|s| excluded.contains(&s.owner_ref))
        {
            mark_removed(&mut removed, LONG_TERM_CONTROL_REVISION_NAMESPACE, &k);
        }
    }
    for (k, t) in tombstones {
        if excluded.iter().any(|o| o.owner_id == t.record_id) {
            mark_removed(&mut removed, LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE, &k);
        }
    }
    for (k, a) in
        ns_values::<LongTermMemoryControlAuditEvent>(snapshot, LONG_TERM_CONTROL_AUDIT_NAMESPACE)?
    {
        let drop_ev = a.effects.iter().any(|eff| match eff {
            ControlEffectRef::Revision { transition, .. } => {
                excluded.contains(&transition.predecessor.owner_ref)
                    || transition
                        .successor
                        .as_ref()
                        .is_some_and(|s| excluded.contains(&s.owner_ref))
            }
            ControlEffectRef::Tombstone { record_id, .. } => {
                excluded.iter().any(|o| o.owner_id == *record_id)
            }
            ControlEffectRef::Policy { .. } => false,
        });
        if drop_ev {
            mark_removed(&mut removed, LONG_TERM_CONTROL_AUDIT_NAMESPACE, &k);
        }
    }
    for (ns, keys) in &removed {
        if let Some(map) = snapshot.json.get_mut(ns) {
            for k in keys {
                map.remove(k);
            }
            if map.is_empty() {
                snapshot.json.remove(ns);
            }
        }
    }
    let heads: Vec<LongTermMemoryHeadManifest> =
        ns_values::<LongTermMemoryHeadManifest>(snapshot, LONG_TERM_HEAD_MANIFEST_NAMESPACE)?
            .into_iter()
            .map(|(_, v)| v)
            .collect();
    let kept_materials: Vec<LongTermMemoryVersionMaterial> =
        ns_values::<LongTermMemoryVersionMaterial>(snapshot, LONG_TERM_VERSION_MATERIAL_NAMESPACE)?
            .into_iter()
            .map(|(_, v)| v)
            .collect();
    let kept_revisions: BTreeMap<String, LongTermMemoryControlRevision> =
        ns_values(snapshot, LONG_TERM_CONTROL_REVISION_NAMESPACE)?
            .into_iter()
            .collect();
    let kept_tombstones: BTreeMap<String, LongTermMemoryTombstone> =
        ns_values(snapshot, LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE)?
            .into_iter()
            .collect();
    let kept_materials_by_ref: BTreeMap<_, _> = kept_materials
        .iter()
        .map(|m| (m.owner_revision_ref(), m))
        .collect();
    let (mut transitions, mut bindings, mut purged_successors) =
        (Vec::new(), Vec::new(), Vec::new());
    for b in &original_root.transition_bindings {
        if excluded.contains(&b.predecessor.owner_ref) {
            continue;
        }
        let rev = kept_revisions
            .get(&b.control_revision_physical_key)
            .ok_or_else(|| {
                Error::config(
                    EXPORT_STAGE,
                    "retained long-term transition is missing its control revision",
                )
            })?;
        if rev.transition.predecessor != b.predecessor
            || rev.content_digest != b.control_revision_content_digest
        {
            return Err(Error::config(
                EXPORT_STAGE,
                "retained long-term transition binding differs from its control revision",
            ));
        }
        if let Some(successor) = rev.transition.successor.as_ref() {
            if !kept_materials_by_ref.contains_key(successor) {
                let pred_mat = kept_materials_by_ref
                    .get(&rev.transition.predecessor)
                    .copied()
                    .ok_or_else(|| {
                        Error::config(
                            EXPORT_STAGE,
                            "retained long-term transition is missing its predecessor material",
                        )
                    })?;
                let tomb_key = scoped_long_term_control_storage_key(
                    memory_space_id,
                    LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
                    &successor.owner_ref.owner_id,
                )?;
                let tomb = kept_tombstones.get(&tomb_key).ok_or_else(|| {
                    Error::config(
                        EXPORT_STAGE,
                        "retained superseded transition is missing its purged successor tombstone",
                    )
                })?;
                let mut succ_revs = Vec::with_capacity(tomb.purged_control_revision_ids.len());
                for rev_id in &tomb.purged_control_revision_ids {
                    let rk = scoped_long_term_control_storage_key(
                        memory_space_id,
                        LONG_TERM_CONTROL_REVISION_NAMESPACE,
                        rev_id,
                    )?;
                    let r = kept_revisions.get(&rk).ok_or_else(|| {
                        Error::config(
                            EXPORT_STAGE,
                            "retained purged successor is missing its control revision chain",
                        )
                    })?;
                    succ_revs.push(r.clone());
                }
                let proof =
                    VerifiedPurgedCrossOwnerSuccessor::verify(rev, pred_mat, tomb, &succ_revs)
                        .map_err(|e| Error::config(EXPORT_STAGE, e.to_string()))?;
                purged_successors.push(proof);
            }
        }
        transitions.push(rev.transition.clone());
        bindings.push(LongTermMemoryVersionTransitionBinding::new(
            b.predecessor.clone(),
            b.control_revision_physical_key.clone(),
            b.control_revision_content_digest.clone(),
        )?);
    }
    snapshot
        .json
        .remove(LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE);
    if !heads.is_empty() || !kept_materials.is_empty() || !transitions.is_empty() {
        let rebuilt = LongTermMemoryVersionScopeManifest::build(
            memory_space_id,
            memory_space_id,
            original_root.manifest_revision,
            &heads,
            &kept_materials,
            &transitions,
            &bindings,
            max_retained_revisions_per_owner,
            &purged_successors,
        )
        .map_err(|e| Error::config(EXPORT_STAGE, e.to_string()))?;
        insert_json(
            snapshot,
            LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE,
            rebuilt.physical_key.clone(),
            rebuilt,
        )?;
    }
    let ctrl_key = control_plane_scope_manifest_key(memory_space_id, memory_space_id)?;
    let orig_ctrl = snapshot
        .json
        .get_mut(CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE)
        .and_then(|m| m.remove(&ctrl_key))
        .map(bm_core::compact_runtime::json::from_value::<ControlPlaneScopeManifest>)
        .transpose()
        .map_err(|e| Error::config(EXPORT_STAGE, e.to_string()))?;
    if snapshot
        .json
        .get(CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE)
        .is_some_and(BTreeMap::is_empty)
    {
        snapshot.json.remove(CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE);
    }
    let mut ctrl_entries = Vec::new();
    for ns in [
        LONG_TERM_CONTROL_REVISION_NAMESPACE,
        LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
        LONG_TERM_GOVERNANCE_POLICY_NAMESPACE,
        LONG_TERM_CONTROL_AUDIT_NAMESPACE,
    ] {
        if let Some(map) = snapshot.json.get(ns) {
            for (k, v) in map {
                ctrl_entries.push(ControlPlaneScopeEntry::from_json(ns, k, v)?);
            }
        }
    }
    if !ctrl_entries.is_empty() {
        let rev = orig_ctrl
            .ok_or_else(|| {
                Error::config(
                    EXPORT_STAGE,
                    "retained control documents require their source manifest",
                )
            })?
            .revision;
        let rebuilt = ControlPlaneScopeManifest::build(
            rev,
            memory_space_id,
            memory_space_id,
            ctrl_entries,
            max_scope_entries,
        )?;
        insert_json(
            snapshot,
            CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE,
            rebuilt.physical_key.clone(),
            rebuilt,
        )?;
    }
    Ok(removed)
}

pub(crate) fn rebuild_projected_evidence_source_claim_closure(
    snapshot: &mut StoreSnapshot,
    memory_space_id: &str,
    mounted_subject_id: &str,
    max_scope_entries: usize,
) -> Result<()> {
    let owners: Vec<GovernedEvidenceDocument> =
        ns_values::<GovernedEvidenceDocument>(snapshot, GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE)?
            .into_iter()
            .map(|(_, v)| v)
            .collect();
    let mut claims: BTreeMap<String, GovernedEvidenceSourceRef> =
        ns_values(snapshot, GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE)?
            .into_iter()
            .collect();
    let mut retained_claims = Vec::with_capacity(owners.len());
    let mut bindings = Vec::with_capacity(owners.len());
    for owner in &owners {
        if owner.memory_space_id != memory_space_id
            || owner.mounted_subject_id != mounted_subject_id
        {
            return Err(Error::config(
                EXPORT_STAGE,
                "retained evidence owner is outside the projected scope",
            ));
        }
        let expected = governed_evidence_source_ref_from_document(owner)
            .map_err(|e| Error::config(EXPORT_STAGE, format!("{e:?}")))?;
        let claim = claims.remove(&expected.physical_key).ok_or_else(|| {
            Error::config(
                EXPORT_STAGE,
                "retained evidence owner is missing its source claim",
            )
        })?;
        validate_governed_evidence_source_ref(owner, &claim)
            .map_err(|e| Error::config(EXPORT_STAGE, format!("{e:?}")))?;
        bindings.push(GovernedEvidenceOwnerClaimBinding::from_document_claim(
            owner, &claim,
        )?);
        retained_claims.push(claim);
    }
    snapshot.json.remove(GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE);
    snapshot
        .json
        .remove(GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE);
    for claim in retained_claims {
        insert_json(
            snapshot,
            GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE,
            claim.physical_key.clone(),
            claim,
        )?;
    }
    if !owners.is_empty() {
        let manifest = GovernedEvidenceSourceClaimManifest::build(
            memory_space_id,
            mounted_subject_id,
            bindings,
            max_scope_entries,
        )?;
        insert_json(
            snapshot,
            GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE,
            manifest.physical_key.clone(),
            manifest,
        )?;
    }
    Ok(())
}

pub(crate) fn rebuild_projected_facet_closure(
    snapshot: &mut StoreSnapshot,
    memory_space_id: &str,
    mounted_subject_id: &str,
    retained_owners: &BTreeSet<GovernedMemoryOwnerRef>,
) -> Result<()> {
    let lane_for = |plane: GovernedMemoryOwnerPlane| match plane {
        GovernedMemoryOwnerPlane::LongTerm => Ok(memory_space_id),
        GovernedMemoryOwnerPlane::EvidenceDocument => Ok(mounted_subject_id),
        _ => Err(Error::config(
            EXPORT_STAGE,
            "projected facet owner uses an unsupported owner plane",
        )),
    };
    let mut owner_versions = BTreeMap::<String, Vec<MemoryFacetOwnerVersion>>::new();
    let mut posting_revs = BTreeMap::<String, Vec<MemoryFacetPostingRevision>>::new();
    let mut new_indexes = BTreeMap::new();
    if let Some(map) = snapshot.json.remove(MEMORY_FACET_INDEX_NAMESPACE) {
        for (k, v) in map {
            let doc: MemoryFacetIndexDoc = bm_core::compact_runtime::json::from_value_ref(&v)
                .map_err(|e| Error::config(EXPORT_STAGE, e.to_string()))?;
            if retained_owners.contains(&doc.owner_ref) {
                let lane = lane_for(doc.owner_ref.owner_plane)?;
                if doc.memory_space_id != memory_space_id
                    || doc.subject_ids.len() != 1
                    || doc.subject_ids[0] != lane
                {
                    return Err(Error::config(
                        EXPORT_STAGE,
                        "projected facet index uses a non-canonical owner lane",
                    ));
                }
                owner_versions
                    .entry(lane.to_string())
                    .or_default()
                    .push(MemoryFacetOwnerVersion {
                        owner_ref: doc.owner_ref,
                        owner_revision: doc.owner_revision,
                        facet_index_revision: doc.facet_index_revision,
                    });
                new_indexes.insert(k, v);
            }
        }
    }
    if !new_indexes.is_empty() {
        snapshot
            .json
            .insert(MEMORY_FACET_INDEX_NAMESPACE.to_string(), new_indexes);
    }
    let mut manifest_docs = BTreeMap::<String, (String, MemoryFacetIndexManifest)>::new();
    let mut new_postings = BTreeMap::new();
    if let Some(map) = snapshot.json.remove(MEMORY_FACET_POSTING_NAMESPACE) {
        for (k, v) in map {
            if v.get("posting_revisions").is_some() {
                let m: MemoryFacetIndexManifest = bm_core::compact_runtime::json::from_value(v)
                    .map_err(|e| Error::config(EXPORT_STAGE, e.to_string()))?;
                let expected = memory_facet_manifest_key(memory_space_id, &m.subject_id)
                    .map_err(|e| Error::config(EXPORT_STAGE, format!("{e:?}")))?;
                if m.memory_space_id != memory_space_id
                    || (m.subject_id != memory_space_id && m.subject_id != mounted_subject_id)
                    || k != expected
                {
                    return Err(Error::config(
                        EXPORT_STAGE,
                        "facet manifest is outside exact archive scope",
                    ));
                }
                if manifest_docs.insert(m.subject_id.clone(), (k, m)).is_some() {
                    return Err(Error::config(
                        EXPORT_STAGE,
                        "duplicate owner-lane facet manifest in archive",
                    ));
                }
                continue;
            }
            let mut posting: MemoryFacetPostingDoc = bm_core::compact_runtime::json::from_value(v)
                .map_err(|e| Error::config(EXPORT_STAGE, e.to_string()))?;
            if posting.memory_space_id != memory_space_id
                || (posting.subject_id != memory_space_id
                    && posting.subject_id != mounted_subject_id)
            {
                return Err(Error::config(
                    EXPORT_STAGE,
                    "facet posting is outside exact archive scope",
                ));
            }
            posting
                .owner_versions
                .retain(|ov| retained_owners.contains(&ov.owner_ref));
            if !posting.owner_versions.is_empty() {
                for ov in &posting.owner_versions {
                    if lane_for(ov.owner_ref.owner_plane)? != posting.subject_id {
                        return Err(Error::config(
                            EXPORT_STAGE,
                            "facet posting mixes owner lanes",
                        ));
                    }
                }
                posting.owner_versions.compact_sort();
                posting_revs
                    .entry(posting.subject_id.clone())
                    .or_default()
                    .push(MemoryFacetPostingRevision {
                        posting_key: posting.posting_key.clone(),
                        revision: posting.revision,
                    });
                let encoded = bm_core::compact_runtime::json::to_value(posting)
                    .map_err(|e| Error::config(EXPORT_STAGE, e.to_string()))?;
                new_postings.insert(k, encoded);
            }
        }
    }
    for (lane, mut ovs) in owner_versions {
        ovs.compact_sort();
        let mut prs = posting_revs.remove(&lane).unwrap_or_default();
        prs.compact_sort();
        let Some((mk, mut manifest)) = manifest_docs.remove(&lane) else {
            if prs.is_empty() {
                continue;
            }
            return Err(Error::config(
                EXPORT_STAGE,
                "retained governed owners require their owner-lane facet manifest",
            ));
        };
        manifest.owner_versions = ovs;
        manifest.posting_revisions = prs;
        manifest.owner_doc_count = manifest.owner_versions.len();
        manifest.posting_doc_count = manifest.posting_revisions.len();
        let encoded = bm_core::compact_runtime::json::to_value(manifest)
            .map_err(|e| Error::config(EXPORT_STAGE, e.to_string()))?;
        new_postings.insert(mk, encoded);
    }
    if !new_postings.is_empty() {
        snapshot
            .json
            .insert(MEMORY_FACET_POSTING_NAMESPACE.to_string(), new_postings);
    }
    Ok(())
}

/// Collects active LTM head and Evidence document facet owner keys allowed to own a
/// `MemoryFacetIndexDoc` even when they have zero facet postings (and thus no facet manifest).
pub(super) fn collect_active_owner_facet_keys(
    snap: &dyn crate::storage::backend::StorageSnapshot,
    stage: &'static str,
    bound_facet_owners: &mut BTreeSet<String>,
) -> Result<()> {
    for (k, v) in snap.list_json_prefix(LONG_TERM_HEAD_MANIFEST_NAMESPACE, "")? {
        let h: LongTermMemoryHeadManifest =
            bm_core::compact_runtime::json::from_value(v).map_err(|e| {
                Error::config(
                    stage,
                    format!("invalid {LONG_TERM_HEAD_MANIFEST_NAMESPACE}/{k}: {e}"),
                )
            })?;
        if h.terminal_transition_ref.is_none() {
            let fk = scoped_memory_facet_owner_storage_key(
                &h.memory_space_id,
                &h.factual_owner_id,
                &h.owner_ref,
            )
            .map_err(|e| Error::config(stage, format!("{e:?}")))?;
            bound_facet_owners.insert(fk);
        }
    }
    for (k, v) in snap.list_json_prefix(GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE, "")? {
        let doc: GovernedEvidenceDocument =
            bm_core::compact_runtime::json::from_value(v).map_err(|e| {
                Error::config(
                    stage,
                    format!("invalid {GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE}/{k}: {e}"),
                )
            })?;
        let owner_ref = GovernedMemoryOwnerRef::new(
            GovernedMemoryOwnerPlane::EvidenceDocument,
            doc.document_id,
        );
        let fk = scoped_memory_facet_owner_storage_key(
            &doc.memory_space_id,
            &doc.mounted_subject_id,
            &owner_ref,
        )
        .map_err(|e| Error::config(stage, format!("{e:?}")))?;
        bound_facet_owners.insert(fk);
    }
    Ok(())
}

/// Validates perception image, transcript domain, open-turn ban, and full recall/orphan closures.
pub(crate) fn validate_scoped_governed_closure(
    snapshot: &StoreSnapshot,
    scope: &MemoryArchiveScope,
    capacity: StoreCapacityBudget,
) -> Result<()> {
    let view = super::snapshot_verify::SnapshotRefView::new(snapshot);
    super::snapshot_verify::validate_scoped_governed_closure_in_snapshot(&view, scope, capacity)
}
