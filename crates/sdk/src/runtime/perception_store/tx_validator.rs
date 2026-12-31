//! Incremental O(changed_owners) perception transaction post-image validator entry and
//! dependency closure expansion.

use std::collections::{BTreeMap, BTreeSet};

use bm_core::memory::{
    LongTermMemoryVersionMaterial, PerceptionEpisodeSourceRef, PerceptionReplyEvidenceV1,
    PerceptionSourceDependentKindV1, PerceptionSourceDependentsRootV1,
    SubjectSoulRevisionMaterialV1, SubjectSoulScopeManifestV1, SubjectSoulSourceRefV1,
    TranscriptExternalContentUseV1, TranscriptTurnHeader,
};
use bm_core::{Error, Result};
use serde_json::Value;

use crate::runtime::recall_store::{
    LONG_TERM_HEAD_MANIFEST_NAMESPACE, LONG_TERM_VERSION_MATERIAL_NAMESPACE,
};
use crate::runtime::soul_store::keys::{
    subject_soul_scope_key, SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE,
    SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE, SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE,
};
use crate::storage::backend::StorageSnapshot;
use crate::storage::schema::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE;
use crate::storage::types::{Mutation, Precondition, StoreEventScope, WriteBatch};

use super::episode_contract::{perception_episode_storage_key, perception_source_fence_key};
use super::graph_and_replay::perception_transaction_dependency_addresses;
use super::replay_verify::replay_owner_addresses;
use super::tx_lineage_and_episodes::{
    validate_dependents_root_updates, validate_episode_deletes, validate_episode_puts,
    validate_visual_lineage_mutations, PerceptionGraphMutations,
};
use super::tx_source_state::{
    check_pre_decode_guards, collect_perception_episode_deltas, validate_source_state_mutations,
};
use super::types::PerceptionEpisodeEvidenceV1;
use super::{
    invalid, PERCEPTION_EPISODE_NAMESPACE, PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE,
    PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE, PERCEPTION_MEDIA_NAMESPACE,
    PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE, PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE,
    PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE, PERCEPTION_SOURCE_FENCE_NAMESPACE,
    PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE, PERCEPTION_TURN_TAINT_NAMESPACE,
};

struct ReadClosure {
    existing_json_pre: BTreeSet<(String, String)>,
    pending_pre: Vec<Precondition>,
    visited: BTreeSet<(String, String)>,
    before: BTreeMap<(String, String), Value>,
}

impl ReadClosure {
    fn new(batch: &WriteBatch) -> Self {
        let mut existing_json_pre = BTreeSet::new();
        for pre in &batch.preconditions {
            if let Precondition::JsonExact { namespace, key, .. }
            | Precondition::JsonAbsent { namespace, key } = pre
            {
                existing_json_pre.insert((namespace.clone(), key.clone()));
            }
        }
        Self {
            existing_json_pre,
            pending_pre: Vec::new(),
            visited: BTreeSet::new(),
            before: BTreeMap::new(),
        }
    }

    fn flush_preconditions(&mut self, batch: &mut WriteBatch) {
        batch.preconditions.append(&mut self.pending_pre);
    }

    fn record_loaded(&mut self, ns: &str, key: &str, val: Option<Value>) -> Option<Value> {
        let addr = (ns.to_string(), key.to_string());
        self.visited.insert(addr.clone());
        if self.existing_json_pre.insert(addr.clone()) {
            let pre = match &val {
                Some(expected) => Precondition::JsonExact {
                    namespace: addr.0.clone(),
                    key: addr.1.clone(),
                    expected: expected.clone(),
                },
                None => Precondition::JsonAbsent {
                    namespace: addr.0.clone(),
                    key: addr.1.clone(),
                },
            };
            self.pending_pre.push(pre);
        }
        if let Some(v) = &val {
            self.before.insert(addr, v.clone());
        }
        val
    }

    fn consult_json(
        &mut self,
        snap: &dyn StorageSnapshot,
        ns: &str,
        key: &str,
    ) -> Result<Option<Value>> {
        let addr = (ns.to_string(), key.to_string());
        if self.visited.contains(&addr) {
            return Ok(self.before.get(&addr).cloned());
        }
        let val = snap.get_json(ns, key)?;
        Ok(self.record_loaded(ns, key, val))
    }

    fn consult_source_identity_group(
        &mut self,
        snap: &dyn StorageSnapshot,
        id_key: &str,
    ) -> Result<()> {
        for ns in [
            PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE,
            PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE,
            PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE,
            PERCEPTION_SOURCE_FENCE_NAMESPACE,
        ] {
            self.consult_json(snap, ns, id_key)?;
        }
        Ok(())
    }

    fn consult_episode_group(
        &mut self,
        snap: &dyn StorageSnapshot,
        ep_key: &str,
        id_key: Option<&str>,
    ) -> Result<()> {
        for ns in [
            PERCEPTION_EPISODE_NAMESPACE,
            PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE,
            PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE,
            PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE,
        ] {
            self.consult_json(snap, ns, ep_key)?;
        }
        if let Some(k) = id_key {
            self.consult_source_identity_group(snap, k)?;
        }
        Ok(())
    }

    fn consult_source_ref(
        &mut self,
        snap: &dyn StorageSnapshot,
        source: &PerceptionEpisodeSourceRef,
    ) -> Result<()> {
        let ek = perception_episode_storage_key(
            &source.memory_space_id,
            &source.subject_id,
            &source.source,
            &source.episode_id,
        )?;
        let fk = perception_source_fence_key(
            &source.memory_space_id,
            &source.subject_id,
            source.relationship_id.as_deref(),
            &source.source,
        )?;
        self.consult_episode_group(snap, &ek, Some(&fk))
    }
}

fn is_perception_ns(ns: &str) -> bool {
    ns.starts_with("perception_") || ns == PERCEPTION_MEDIA_NAMESPACE
}

fn is_cross_plane_ns(ns: &str) -> bool {
    matches!(
        ns,
        CONVERSATION_TRANSCRIPT_TURN_NAMESPACE
            | LONG_TERM_HEAD_MANIFEST_NAMESPACE
            | LONG_TERM_VERSION_MATERIAL_NAMESPACE
            | SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE
            | SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE
            | SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE
    )
}

fn soul_owner_prefix(key: &str) -> Option<&str> {
    let b = key.as_bytes();
    if b.len() >= 68 && b[0] == b's' && b[1] == b':' && b[34] == b':' && b[67] == b':' {
        Some(&key[..68])
    } else {
        None
    }
}

fn consult_transcript_value(
    closure: &mut ReadClosure,
    snap: &dyn StorageSnapshot,
    value: &Value,
    has_visual_ref: &mut bool,
) -> Result<()> {
    let h: TranscriptTurnHeader = bm_core::compact_runtime::json::from_value_ref(value)
        .map_err(|e| Error::config("perception_cross_plane_decode", e.to_string()))?;
    for u in &h.perception_source_uses {
        *has_visual_ref = true;
        closure.consult_source_ref(snap, &u.source)?;
        if let PerceptionReplyEvidenceV1::ReplayedOwner { owner } = &u.delivery {
            for (ons, ok) in replay_owner_addresses(owner, &u.source)? {
                closure.consult_json(snap, &ons, &ok)?;
            }
        }
    }
    if let Some(manifest) = &h.external_content_manifest {
        for u in &manifest.uses {
            match u {
                TranscriptExternalContentUseV1::Visual { source, .. } => {
                    *has_visual_ref = true;
                    closure.consult_source_ref(snap, source)?;
                }
                TranscriptExternalContentUseV1::ReplayedVisual { source, owner, .. } => {
                    *has_visual_ref = true;
                    closure.consult_source_ref(snap, source)?;
                    for (ons, ok) in replay_owner_addresses(owner, source)? {
                        closure.consult_json(snap, &ons, &ok)?;
                    }
                }
                TranscriptExternalContentUseV1::Other { .. } => {}
            }
        }
    }
    Ok(())
}

fn consult_soul_material_value(
    closure: &mut ReadClosure,
    snap: &dyn StorageSnapshot,
    value: &Value,
    has_visual_ref: &mut bool,
) -> Result<()> {
    let mat: SubjectSoulRevisionMaterialV1 = bm_core::compact_runtime::json::from_value_ref(value)
        .map_err(|e| Error::config("perception_cross_plane_decode", e.to_string()))?;
    let scope_key = subject_soul_scope_key(&mat.memory_space_id, &mat.subject_id, &mat.soul_id)?;
    closure.consult_json(snap, SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE, &scope_key)?;
    closure.consult_json(snap, SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE, &scope_key)?;
    for src in &mat.source_lineage {
        if let SubjectSoulSourceRefV1::Perception(p) = src {
            *has_visual_ref = true;
            closure.consult_source_ref(snap, p)?;
        }
    }
    Ok(())
}

fn consult_soul_scope_materials(
    closure: &mut ReadClosure,
    snap: &dyn StorageSnapshot,
    key: &str,
    put_manifest: Option<&Value>,
    has_visual_ref: &mut bool,
) -> Result<()> {
    closure.consult_json(snap, SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE, key)?;
    let before_manifest = closure.consult_json(snap, SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE, key)?;
    let mut mat_keys = BTreeSet::new();
    for mval in before_manifest.as_ref().into_iter().chain(put_manifest) {
        if let Ok(manifest) =
            bm_core::compact_runtime::json::from_value_ref::<SubjectSoulScopeManifestV1>(mval)
        {
            for e in manifest.entries {
                if e.namespace == SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE {
                    mat_keys.insert(e.physical_key);
                }
            }
        }
    }
    if let Some(prefix) = soul_owner_prefix(key) {
        for (mk, mv) in snap.list_json_prefix(SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE, prefix)? {
            closure.record_loaded(
                SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE,
                &mk,
                Some(mv.clone()),
            );
            mat_keys.remove(&mk);
            consult_soul_material_value(closure, snap, &mv, has_visual_ref)?;
        }
    }
    for mk in mat_keys {
        if let Some(mv) =
            closure.consult_json(snap, SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE, &mk)?
        {
            consult_soul_material_value(closure, snap, &mv, has_visual_ref)?;
        }
    }
    Ok(())
}

fn expand_extra_addresses(ns: &str, value: &Value) -> Result<Vec<(String, String)>> {
    let mut out = Vec::new();
    if ns == PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE {
        let root: PerceptionSourceDependentsRootV1 =
            bm_core::compact_runtime::json::from_value_ref(value)
                .map_err(|e| invalid(e.to_string()))?;
        for edge in root.edges {
            match edge.kind {
                PerceptionSourceDependentKindV1::SoulRoot => {
                    out.push((
                        SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.into(),
                        edge.owner_key.clone(),
                    ));
                    out.push((SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.into(), edge.owner_key));
                }
                PerceptionSourceDependentKindV1::SoulRevision => {
                    out.push((
                        SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE.into(),
                        edge.owner_key,
                    ));
                }
                _ => {}
            }
        }
    } else if ns == SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE {
        let manifest: SubjectSoulScopeManifestV1 =
            bm_core::compact_runtime::json::from_value_ref(value)
                .map_err(|e| invalid(e.to_string()))?;
        let scope_key = subject_soul_scope_key(
            &manifest.memory_space_id,
            &manifest.subject_id,
            &manifest.soul_id,
        )?;
        out.push((SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.into(), scope_key));
        for entry in manifest.entries {
            if entry.namespace == SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE {
                out.push((entry.namespace, entry.physical_key));
            }
        }
    } else if ns == CONVERSATION_TRANSCRIPT_TURN_NAMESPACE {
        if let Ok(h) = bm_core::compact_runtime::json::from_value_ref::<TranscriptTurnHeader>(value)
        {
            if let Some(manifest) = &h.external_content_manifest {
                for u in &manifest.uses {
                    let (source, owner) = match u {
                        TranscriptExternalContentUseV1::Visual { source, .. } => (source, None),
                        TranscriptExternalContentUseV1::ReplayedVisual {
                            source, owner, ..
                        } => (source, Some(owner)),
                        TranscriptExternalContentUseV1::Other { .. } => continue,
                    };
                    let ek = perception_episode_storage_key(
                        &source.memory_space_id,
                        &source.subject_id,
                        &source.source,
                        &source.episode_id,
                    )?;
                    let fk = perception_source_fence_key(
                        &source.memory_space_id,
                        &source.subject_id,
                        source.relationship_id.as_deref(),
                        &source.source,
                    )?;
                    out.push((PERCEPTION_EPISODE_NAMESPACE.into(), ek.clone()));
                    out.push((PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE.into(), ek.clone()));
                    out.push((PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE.into(), ek));
                    out.push((PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE.into(), fk));
                    if let Some(owner) = owner {
                        out.extend(replay_owner_addresses(owner, source)?);
                    }
                }
            }
        }
    }
    Ok(out)
}

fn seed_closure_and_pin_fences(
    snap: &dyn StorageSnapshot,
    batch: &WriteBatch,
    closure: &mut ReadClosure,
) -> Result<bool> {
    let mut has_visual_ref = false;
    let decode_id_key = |v: &Value| {
        bm_core::compact_runtime::json::from_value_ref::<PerceptionEpisodeEvidenceV1>(v)
            .ok()
            .and_then(|ep| {
                perception_source_fence_key(
                    &ep.memory_space_id,
                    &ep.subject_id,
                    ep.relationship_id.as_deref(),
                    &ep.source,
                )
                .ok()
            })
    };
    for m in &batch.mutations {
        match m {
            Mutation::PutJson {
                namespace,
                key,
                value,
            } if namespace == PERCEPTION_EPISODE_NAMESPACE => {
                let id_key = decode_id_key(value);
                closure.consult_episode_group(snap, key, id_key.as_deref())?;
            }
            Mutation::DeleteJson { namespace, key }
            | Mutation::DeleteJsonIfPresent { namespace, key }
                if namespace == PERCEPTION_EPISODE_NAMESPACE =>
            {
                let prev = closure.consult_json(snap, namespace, key)?;
                let id_key = prev.as_ref().and_then(decode_id_key);
                closure.consult_episode_group(snap, key, id_key.as_deref())?;
            }
            Mutation::PutJson { namespace, key, .. }
            | Mutation::DeleteJson { namespace, key }
            | Mutation::DeleteJsonIfPresent { namespace, key }
                if matches!(
                    namespace.as_str(),
                    PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE
                        | PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE
                        | PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE
                ) =>
            {
                closure.consult_episode_group(snap, key, None)?;
            }
            Mutation::PutJson { namespace, key, .. }
            | Mutation::DeleteJson { namespace, key }
            | Mutation::DeleteJsonIfPresent { namespace, key }
                if matches!(
                    namespace.as_str(),
                    PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE
                        | PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE
                        | PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE
                        | PERCEPTION_SOURCE_FENCE_NAMESPACE
                ) =>
            {
                closure.consult_source_identity_group(snap, key)?;
            }
            Mutation::PutJson { namespace, key, .. }
                if namespace == PERCEPTION_TURN_TAINT_NAMESPACE =>
            {
                closure.consult_json(snap, namespace, key)?;
            }
            Mutation::PutJson {
                namespace,
                key,
                value,
            } if namespace == CONVERSATION_TRANSCRIPT_TURN_NAMESPACE => {
                if let Some(prev) = closure.consult_json(snap, namespace, key)? {
                    if prev.get("turn_phase").is_some()
                        || prev.get("perception_source_uses").is_some()
                    {
                        consult_transcript_value(closure, snap, &prev, &mut has_visual_ref)?;
                    }
                }
                consult_transcript_value(closure, snap, value, &mut has_visual_ref)?;
            }
            Mutation::DeleteJson { namespace, key }
            | Mutation::DeleteJsonIfPresent { namespace, key }
                if namespace == CONVERSATION_TRANSCRIPT_TURN_NAMESPACE =>
            {
                if let Some(prev) = closure.consult_json(snap, namespace, key)? {
                    if prev.get("turn_phase").is_some()
                        || prev.get("perception_source_uses").is_some()
                    {
                        consult_transcript_value(closure, snap, &prev, &mut has_visual_ref)?;
                    }
                }
            }
            Mutation::PutJson { namespace, key, .. }
            | Mutation::DeleteJson { namespace, key }
            | Mutation::DeleteJsonIfPresent { namespace, key }
                if namespace == LONG_TERM_HEAD_MANIFEST_NAMESPACE =>
            {
                closure.consult_json(snap, namespace, key)?;
            }
            Mutation::PutJson {
                namespace,
                key,
                value,
            } if namespace == LONG_TERM_VERSION_MATERIAL_NAMESPACE => {
                for raw in closure
                    .consult_json(snap, namespace, key)?
                    .as_ref()
                    .filter(|v| v.get("governed_content").is_some())
                    .into_iter()
                    .chain(std::iter::once(value))
                {
                    let mat: LongTermMemoryVersionMaterial =
                        bm_core::compact_runtime::json::from_value_ref(raw).map_err(|e| {
                            Error::config("perception_cross_plane_decode", e.to_string())
                        })?;
                    for src in &mat.governed_content.perception_sources {
                        has_visual_ref = true;
                        closure.consult_source_ref(snap, src)?;
                    }
                }
            }
            Mutation::DeleteJson { namespace, key }
            | Mutation::DeleteJsonIfPresent { namespace, key }
                if namespace == LONG_TERM_VERSION_MATERIAL_NAMESPACE =>
            {
                if let Some(prev) = closure.consult_json(snap, namespace, key)? {
                    if prev.get("governed_content").is_some() {
                        let mat: LongTermMemoryVersionMaterial =
                            bm_core::compact_runtime::json::from_value_ref(&prev).map_err(|e| {
                                Error::config("perception_cross_plane_decode", e.to_string())
                            })?;
                        for src in &mat.governed_content.perception_sources {
                            has_visual_ref = true;
                            closure.consult_source_ref(snap, src)?;
                        }
                    }
                }
            }
            Mutation::PutJson {
                namespace,
                key,
                value,
            } if namespace == SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE => {
                if let Some(prev) = closure.consult_json(snap, namespace, key)? {
                    consult_soul_material_value(closure, snap, &prev, &mut has_visual_ref)?;
                }
                consult_soul_material_value(closure, snap, value, &mut has_visual_ref)?;
            }
            Mutation::DeleteJson { namespace, key }
            | Mutation::DeleteJsonIfPresent { namespace, key }
                if namespace == SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE =>
            {
                if let Some(prev) = closure.consult_json(snap, namespace, key)? {
                    consult_soul_material_value(closure, snap, &prev, &mut has_visual_ref)?;
                }
            }
            Mutation::PutJson {
                namespace,
                key,
                value,
            } if namespace == SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE
                || namespace == SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE =>
            {
                let put_m = (namespace == SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE).then_some(value);
                consult_soul_scope_materials(closure, snap, key, put_m, &mut has_visual_ref)?;
            }
            Mutation::DeleteJson { namespace, key }
            | Mutation::DeleteJsonIfPresent { namespace, key }
                if namespace == SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE
                    || namespace == SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE =>
            {
                consult_soul_scope_materials(closure, snap, key, None, &mut has_visual_ref)?;
            }
            _ => {}
        }
    }
    Ok(has_visual_ref)
}

fn expand_bfs_dependencies(
    snap: &dyn StorageSnapshot,
    batch: &WriteBatch,
    closure: &mut ReadClosure,
) -> Result<()> {
    let mut queue: Vec<(String, Value)> = closure
        .before
        .iter()
        .map(|((ns, _), v)| (ns.clone(), v.clone()))
        .collect();
    for m in &batch.mutations {
        if let Mutation::PutJson {
            namespace, value, ..
        } = m
        {
            if is_perception_ns(namespace) || is_cross_plane_ns(namespace) {
                queue.push((namespace.clone(), value.clone()));
            }
        }
    }
    while let Some((ns, val)) = queue.pop() {
        let mut addrs = if ns == CONVERSATION_TRANSCRIPT_TURN_NAMESPACE
            && val.get("turn_phase").is_none()
            && val.get("perception_source_uses").is_none()
        {
            Vec::new()
        } else {
            perception_transaction_dependency_addresses(&ns, &val)?
        };
        addrs.extend(expand_extra_addresses(&ns, &val)?);
        for (dns, dk) in addrs {
            let addr = (dns.clone(), dk.clone());
            if !closure.visited.contains(&addr) {
                if let Some(dv) = closure.consult_json(snap, &dns, &dk)? {
                    queue.push((dns, dv));
                }
            }
        }
    }
    Ok(())
}

/// Validates perception transaction post-image incrementally (`O(changed_owners)`) against `snap`
/// and pins exact row-level CAS preconditions without any full-namespace scan or untouched BLOB reads.
pub(crate) fn validate_perception_post_image_in_snapshot(
    snap: &dyn StorageSnapshot,
    scope: &StoreEventScope,
    batch: &mut WriteBatch,
    max_entries: usize,
) -> Result<()> {
    let mut touches_perception = false;
    let mut touches_cross_plane = false;
    for m in &batch.mutations {
        let ns = match m {
            Mutation::PutJson { namespace, .. }
            | Mutation::DeleteJson { namespace, .. }
            | Mutation::DeleteJsonIfPresent { namespace, .. }
            | Mutation::PutBlob { namespace, .. }
            | Mutation::DeleteBlob { namespace, .. }
            | Mutation::DeleteBlobIfPresent { namespace, .. } => namespace.as_str(),
            Mutation::AppendEvent(_) | Mutation::DeleteEventIfPresent { .. } => continue,
        };
        if is_perception_ns(ns) {
            touches_perception = true;
        } else if is_cross_plane_ns(ns) {
            touches_cross_plane = true;
        }
    }
    if !touches_perception && !touches_cross_plane {
        return Ok(());
    }

    check_pre_decode_guards(snap, batch)?;

    let mut closure = ReadClosure::new(batch);
    let has_visual_ref = seed_closure_and_pin_fences(snap, batch, &mut closure)?;
    if !touches_perception && !has_visual_ref {
        return Ok(());
    }
    closure.flush_preconditions(batch);
    expand_bfs_dependencies(snap, batch, &mut closure)?;
    closure.flush_preconditions(batch);

    let mut after = closure.before.clone();
    let mut mutated_blobs: BTreeMap<String, Option<Vec<u8>>> = BTreeMap::new();
    for m in &batch.mutations {
        match m {
            Mutation::PutJson {
                namespace,
                key,
                value,
            } => {
                after.insert((namespace.clone(), key.clone()), value.clone());
            }
            Mutation::DeleteJson { namespace, key }
            | Mutation::DeleteJsonIfPresent { namespace, key } => {
                after.remove(&(namespace.clone(), key.clone()));
            }
            Mutation::PutBlob {
                namespace,
                key,
                bytes,
            } if namespace == PERCEPTION_MEDIA_NAMESPACE => {
                mutated_blobs.insert(key.clone(), Some(bytes.clone()));
            }
            Mutation::DeleteBlob { namespace, key }
            | Mutation::DeleteBlobIfPresent { namespace, key }
                if namespace == PERCEPTION_MEDIA_NAMESPACE =>
            {
                mutated_blobs.insert(key.clone(), None);
            }
            _ => {}
        }
    }

    let episode_deltas = collect_perception_episode_deltas(batch, &closure.before)?;
    validate_source_state_mutations(
        scope,
        batch,
        &closure.before,
        &after,
        &episode_deltas,
        max_entries,
    )?;

    let mut graph_muts = PerceptionGraphMutations::default();
    for m in &batch.mutations {
        match m {
            Mutation::PutJson { namespace, key, .. } => match namespace.as_str() {
                PERCEPTION_EPISODE_NAMESPACE => {
                    graph_muts.episode_puts.insert(key.as_str());
                }
                PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE => {
                    graph_muts.tombstone_puts.insert(key.as_str());
                }
                PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE => {
                    graph_muts.root_puts.insert(key.as_str());
                }
                PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE => {
                    graph_muts.historical_puts.insert(key.as_str());
                }
                _ => {}
            },
            Mutation::DeleteJson { namespace, key }
            | Mutation::DeleteJsonIfPresent { namespace, key } => match namespace.as_str() {
                PERCEPTION_EPISODE_NAMESPACE => {
                    if matches!(m, Mutation::DeleteJson { .. })
                        || closure
                            .before
                            .contains_key(&(PERCEPTION_EPISODE_NAMESPACE.into(), key.clone()))
                    {
                        graph_muts.episode_deletes.insert(key.as_str());
                    }
                }
                PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE => {
                    graph_muts.root_deletes.insert(key.as_str());
                }
                PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE => {
                    graph_muts.historical_deletes.insert(key.as_str());
                }
                _ => {}
            },
            Mutation::PutBlob { namespace, key, .. } if namespace == PERCEPTION_MEDIA_NAMESPACE => {
                graph_muts.media_puts.insert(key.as_str());
            }
            Mutation::DeleteBlob { namespace, key }
            | Mutation::DeleteBlobIfPresent { namespace, key }
                if namespace == PERCEPTION_MEDIA_NAMESPACE =>
            {
                graph_muts.media_deletes.insert(key.as_str());
            }
            _ => {}
        }
    }

    validate_visual_lineage_mutations(batch, &closure.before, &after, &graph_muts)?;
    if graph_muts.is_empty() {
        return Ok(());
    }
    if !graph_muts
        .episode_puts
        .is_disjoint(&graph_muts.episode_deletes)
    {
        return Err(invalid(
            "episode cannot be inserted and deleted in one transaction",
        ));
    }
    if graph_muts.episode_puts != graph_muts.historical_puts
        || graph_muts.episode_deletes != graph_muts.historical_deletes
    {
        return Err(invalid(
            "episode and historical authorization mutations differ",
        ));
    }
    validate_episode_puts(
        scope,
        &closure.before,
        &after,
        &mutated_blobs,
        &mut graph_muts,
        max_entries,
    )?;
    validate_dependents_root_updates(&closure.before, &after, &mut graph_muts)?;
    validate_episode_deletes(
        scope,
        &closure.before,
        &after,
        &mutated_blobs,
        &mut graph_muts,
    )?;
    if !graph_muts.media_puts.is_empty()
        || !graph_muts.media_deletes.is_empty()
        || !graph_muts.tombstone_puts.is_empty()
        || !graph_muts.root_puts.is_empty()
        || !graph_muts.root_deletes.is_empty()
    {
        return Err(invalid("orphan perception media or tombstone mutation"));
    }
    Ok(())
}
