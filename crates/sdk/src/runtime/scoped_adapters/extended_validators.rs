//! Extended governed post-image validators: explicit long-term control authorization,
//! procedural selection authority immutability, tool-experience/skill transitions, and
//! perception graph closure.

use std::collections::{BTreeMap, BTreeSet};

use bm_core::budget::RuntimeBudgetReport;
use bm_core::memory::{
    LongTermMemoryControlRevision, LongTermTransitionBasis, LONG_TERM_CONTROL_REVISION_NAMESPACE,
};
use bm_core::{Error, Result};

use crate::runtime::perception_store::episode_contract::{
    perception_episode_storage_key, perception_source_fence_key,
};
use crate::runtime::perception_store::graph_and_replay::{
    validate_perception_graph, verify_media_content, verify_media_owner,
};
use crate::runtime::perception_store::types::PerceptionEpisodeEvidenceV1;
use crate::runtime::perception_store::{
    PERCEPTION_EPISODE_NAMESPACE, PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE,
    PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE, PERCEPTION_MEDIA_NAMESPACE,
    PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE, PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE,
    PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE, PERCEPTION_SOURCE_FENCE_NAMESPACE,
    PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE, PERCEPTION_TURN_TAINT_NAMESPACE,
};
use crate::runtime::procedural_store::experience::AgentToolExperienceStoreBudget;
use crate::runtime::procedural_store::experience_graph::{
    validate_agent_tool_experience_post_image_in_snapshot,
    validate_runtime_skill_owner_transitions_in_snapshot,
};
use crate::runtime::procedural_store::selection::assert_selection_authority_immutable_in_batch;
use crate::runtime::procedural_store::{
    AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE, AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
    AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE,
};
use crate::runtime::recall_store::{
    LONG_TERM_HEAD_MANIFEST_NAMESPACE, LONG_TERM_VERSION_MATERIAL_NAMESPACE,
};
use crate::runtime::soul_store::keys::{
    SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE, SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE,
    SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE,
};
use crate::storage::backend::{sha256_bytes, StorageSnapshot};
use crate::storage::schema::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE;
use crate::storage::types::{Mutation, Precondition, StoreEventScope, WriteBatch};

/// Authorizes explicit `LongTermTransitionBasis::ExplicitControl` revisions inside a governed batch.
#[derive(Clone, Debug)]
pub(crate) struct LongTermControlRevisionAuthorizer {
    pub(crate) memory_space_id: String,
    pub(crate) actor_subject_id: String,
    pub(crate) revision_digests: BTreeSet<String>,
}

impl LongTermControlRevisionAuthorizer {
    pub(crate) fn from_mutations(space: &str, actor: &str, mutations: &[Mutation]) -> Result<Self> {
        let mut revision_digests = BTreeSet::new();
        for m in mutations {
            if let Mutation::PutJson {
                namespace, value, ..
            } = m
            {
                if namespace == LONG_TERM_CONTROL_REVISION_NAMESPACE {
                    let rev: LongTermMemoryControlRevision =
                        bm_core::compact_runtime::json::from_value_ref(value).map_err(|e| {
                            Error::config("long_term_control_authority", e.to_string())
                        })?;
                    rev.validate_contract()?;
                    if rev.memory_space_id != space
                        || rev.actor_subject_id.as_deref() != Some(actor)
                        || !matches!(rev.basis, LongTermTransitionBasis::ExplicitControl)
                    {
                        return Err(Error::config_code(
                            "long_term_control_authority",
                            "revision_owner_mismatch",
                        ));
                    }
                    revision_digests.insert(rev.content_digest);
                }
            }
        }
        Ok(Self {
            memory_space_id: space.to_string(),
            actor_subject_id: actor.to_string(),
            revision_digests,
        })
    }

    pub(crate) fn authorizes(&self, revision: &LongTermMemoryControlRevision) -> bool {
        revision.memory_space_id == self.memory_space_id
            && revision.actor_subject_id.as_deref() == Some(self.actor_subject_id.as_str())
            && self.revision_digests.contains(&revision.content_digest)
    }
}

pub(crate) use super::commit_validators::validate_explicit_long_term_control_authorization;

fn pin_json_before_image(
    snap: &dyn StorageSnapshot,
    batch: &mut WriteBatch,
    seen: &mut BTreeSet<(String, String)>,
    namespace: &str,
    key: &str,
) -> Result<()> {
    let addr = (namespace.to_string(), key.to_string());
    if !seen.insert(addr) {
        return Ok(());
    }
    let pre = match snap.get_json(namespace, key)? {
        Some(expected) => Precondition::JsonExact {
            namespace: namespace.to_string(),
            key: key.to_string(),
            expected,
        },
        None => Precondition::JsonAbsent {
            namespace: namespace.to_string(),
            key: key.to_string(),
        },
    };
    batch.preconditions.push(pre);
    Ok(())
}

fn pin_source_ref_fences(
    snap: &dyn StorageSnapshot,
    batch: &mut WriteBatch,
    seen: &mut BTreeSet<(String, String)>,
    source: &bm_core::memory::PerceptionEpisodeSourceRef,
) -> Result<()> {
    let ek = perception_episode_storage_key(
        &source.memory_space_id,
        &source.subject_id,
        &source.source,
        &source.episode_id,
    )?;
    let fence_key = perception_source_fence_key(
        &source.memory_space_id,
        &source.subject_id,
        source.relationship_id.as_deref(),
        &source.source,
    )?;
    for (ns, k) in [
        (PERCEPTION_EPISODE_NAMESPACE, ek.as_str()),
        (PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE, ek.as_str()),
        (
            PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE,
            fence_key.as_str(),
        ),
        (PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE, ek.as_str()),
        (PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE, ek.as_str()),
    ] {
        pin_json_before_image(snap, batch, seen, ns, k)?;
    }
    Ok(())
}

fn pin_episode_and_source_group(
    snap: &dyn StorageSnapshot,
    batch: &mut WriteBatch,
    seen: &mut BTreeSet<(String, String)>,
    ep_key: &str,
    id_key: Option<&str>,
) -> Result<()> {
    for ns in [
        PERCEPTION_EPISODE_NAMESPACE,
        PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE,
        PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE,
        PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE,
    ] {
        pin_json_before_image(snap, batch, seen, ns, ep_key)?;
    }
    if let Some(id_k) = id_key {
        pin_source_identity_group(snap, batch, seen, id_k)?;
    }
    Ok(())
}

fn pin_source_identity_group(
    snap: &dyn StorageSnapshot,
    batch: &mut WriteBatch,
    seen: &mut BTreeSet<(String, String)>,
    id_key: &str,
) -> Result<()> {
    for ns in [
        PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE,
        PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE,
        PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE,
    ] {
        pin_json_before_image(snap, batch, seen, ns, id_key)?;
    }
    Ok(())
}

fn pin_perception_cas_fences_in_snapshot(
    snap: &dyn StorageSnapshot,
    batch: &mut WriteBatch,
    existing_json_pre: &mut BTreeSet<(String, String)>,
) -> Result<()> {
    let existing_prefix_counts: BTreeSet<String> = batch
        .preconditions
        .iter()
        .filter_map(|p| match p {
            Precondition::JsonPrefixCount {
                namespace, prefix, ..
            } if prefix.is_empty() => Some(namespace.clone()),
            _ => None,
        })
        .collect();
    for ns in [
        PERCEPTION_EPISODE_NAMESPACE,
        PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE,
    ] {
        if !existing_prefix_counts.contains(ns) {
            let expected_count = snap.list_json_prefix(ns, "")?.len();
            batch.preconditions.push(Precondition::JsonPrefixCount {
                namespace: ns.to_string(),
                prefix: String::new(),
                expected_count,
            });
        }
    }
    let mutations = batch.mutations.clone();
    for m in &mutations {
        match m {
            Mutation::PutJson {
                namespace,
                key,
                value,
            } if namespace == PERCEPTION_EPISODE_NAMESPACE => {
                let ep: PerceptionEpisodeEvidenceV1 =
                    bm_core::compact_runtime::json::from_value_ref(value)
                        .map_err(|e| Error::config("perception_episode_decode", e.to_string()))?;
                let id_key = perception_source_fence_key(
                    &ep.memory_space_id,
                    &ep.subject_id,
                    ep.relationship_id.as_deref(),
                    &ep.source,
                )?;
                pin_episode_and_source_group(
                    snap,
                    batch,
                    existing_json_pre,
                    key,
                    Some(id_key.as_str()),
                )?;
            }
            Mutation::DeleteJson { namespace, key }
            | Mutation::DeleteJsonIfPresent { namespace, key }
                if namespace == PERCEPTION_EPISODE_NAMESPACE =>
            {
                let id_key = match snap.get_json(PERCEPTION_EPISODE_NAMESPACE, key)? {
                    Some(prev) => {
                        let ep: PerceptionEpisodeEvidenceV1 =
                            bm_core::compact_runtime::json::from_value_ref(&prev).map_err(|e| {
                                Error::config("perception_episode_decode", e.to_string())
                            })?;
                        Some(perception_source_fence_key(
                            &ep.memory_space_id,
                            &ep.subject_id,
                            ep.relationship_id.as_deref(),
                            &ep.source,
                        )?)
                    }
                    None => None,
                };
                pin_episode_and_source_group(
                    snap,
                    batch,
                    existing_json_pre,
                    key,
                    id_key.as_deref(),
                )?;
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
                pin_episode_and_source_group(snap, batch, existing_json_pre, key, None)?;
            }
            Mutation::PutJson { namespace, key, .. }
            | Mutation::DeleteJson { namespace, key }
            | Mutation::DeleteJsonIfPresent { namespace, key }
                if matches!(
                    namespace.as_str(),
                    PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE
                        | PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE
                        | PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE
                ) =>
            {
                pin_source_identity_group(snap, batch, existing_json_pre, key)?;
            }
            Mutation::PutJson { namespace, key, .. }
            | Mutation::DeleteJson { namespace, key }
            | Mutation::DeleteJsonIfPresent { namespace, key }
                if namespace == LONG_TERM_HEAD_MANIFEST_NAMESPACE =>
            {
                pin_json_before_image(snap, batch, existing_json_pre, namespace, key)?;
            }
            Mutation::PutJson {
                namespace,
                key,
                value,
            } if namespace == CONVERSATION_TRANSCRIPT_TURN_NAMESPACE => {
                pin_json_before_image(snap, batch, existing_json_pre, namespace, key)?;
                let h: bm_core::memory::TranscriptTurnHeader =
                    bm_core::compact_runtime::json::from_value_ref(value).map_err(|e| {
                        Error::config("perception_cross_plane_decode", e.to_string())
                    })?;
                for u in &h.perception_source_uses {
                    pin_source_ref_fences(snap, batch, existing_json_pre, &u.source)?;
                    if let bm_core::memory::PerceptionReplyEvidenceV1::ReplayedOwner { owner } =
                        &u.delivery
                    {
                        for (ons, ok) in
                            crate::runtime::perception_store::replay_verify::replay_owner_addresses(
                                owner, &u.source,
                            )?
                        {
                            pin_json_before_image(snap, batch, existing_json_pre, &ons, &ok)?;
                        }
                    }
                }
            }
            Mutation::DeleteJson { namespace, key }
            | Mutation::DeleteJsonIfPresent { namespace, key }
                if namespace == CONVERSATION_TRANSCRIPT_TURN_NAMESPACE
                    || namespace == LONG_TERM_VERSION_MATERIAL_NAMESPACE =>
            {
                pin_json_before_image(snap, batch, existing_json_pre, namespace, key)?;
            }
            Mutation::DeleteJson { namespace, key }
            | Mutation::DeleteJsonIfPresent { namespace, key }
                if namespace == SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE =>
            {
                pin_json_before_image(snap, batch, existing_json_pre, namespace, key)?;
                if let Some(before) = snap.get_json(namespace, key)? {
                    let mat: bm_core::memory::SubjectSoulRevisionMaterialV1 =
                        bm_core::compact_runtime::json::from_value(before).map_err(|e| {
                            Error::config("perception_cross_plane_decode", e.to_string())
                        })?;
                    let scope_key = crate::runtime::soul_store::keys::subject_soul_scope_key(
                        &mat.memory_space_id,
                        &mat.subject_id,
                        &mat.soul_id,
                    )?;
                    pin_json_before_image(
                        snap,
                        batch,
                        existing_json_pre,
                        SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE,
                        &scope_key,
                    )?;
                    pin_json_before_image(
                        snap,
                        batch,
                        existing_json_pre,
                        SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE,
                        &scope_key,
                    )?;
                    for src in &mat.source_lineage {
                        if let bm_core::memory::SubjectSoulSourceRefV1::Perception(p) = src {
                            pin_source_ref_fences(snap, batch, existing_json_pre, p)?;
                        }
                    }
                }
            }
            Mutation::PutJson {
                namespace,
                key,
                value,
            } if namespace == LONG_TERM_VERSION_MATERIAL_NAMESPACE => {
                pin_json_before_image(snap, batch, existing_json_pre, namespace, key)?;
                let mat: bm_core::memory::LongTermMemoryVersionMaterial =
                    bm_core::compact_runtime::json::from_value_ref(value).map_err(|e| {
                        Error::config("perception_cross_plane_decode", e.to_string())
                    })?;
                for src in &mat.governed_content.perception_sources {
                    pin_source_ref_fences(snap, batch, existing_json_pre, src)?;
                }
            }
            Mutation::PutJson {
                namespace,
                key,
                value,
            } if namespace == SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE => {
                pin_json_before_image(snap, batch, existing_json_pre, namespace, key)?;
                let mat: bm_core::memory::SubjectSoulRevisionMaterialV1 =
                    bm_core::compact_runtime::json::from_value_ref(value).map_err(|e| {
                        Error::config("perception_cross_plane_decode", e.to_string())
                    })?;
                let scope_key = crate::runtime::soul_store::keys::subject_soul_scope_key(
                    &mat.memory_space_id,
                    &mat.subject_id,
                    &mat.soul_id,
                )?;
                pin_json_before_image(
                    snap,
                    batch,
                    existing_json_pre,
                    SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE,
                    &scope_key,
                )?;
                pin_json_before_image(
                    snap,
                    batch,
                    existing_json_pre,
                    SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE,
                    &scope_key,
                )?;
                for src in &mat.source_lineage {
                    if let bm_core::memory::SubjectSoulSourceRefV1::Perception(p) = src {
                        pin_source_ref_fences(snap, batch, existing_json_pre, p)?;
                    }
                }
            }
            Mutation::PutJson { namespace, key, .. }
            | Mutation::DeleteJson { namespace, key }
            | Mutation::DeleteJsonIfPresent { namespace, key }
                if namespace == SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE
                    || namespace == SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE =>
            {
                pin_json_before_image(
                    snap,
                    batch,
                    existing_json_pre,
                    SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE,
                    key,
                )?;
                pin_json_before_image(
                    snap,
                    batch,
                    existing_json_pre,
                    SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE,
                    key,
                )?;
                for (mk, mv) in
                    snap.list_json_prefix(SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE, "")?
                {
                    let mat: bm_core::memory::SubjectSoulRevisionMaterialV1 =
                        bm_core::compact_runtime::json::from_value_ref(&mv).map_err(|e| {
                            Error::config("perception_cross_plane_decode", e.to_string())
                        })?;
                    let mat_scope = crate::runtime::soul_store::keys::subject_soul_scope_key(
                        &mat.memory_space_id,
                        &mat.subject_id,
                        &mat.soul_id,
                    )?;
                    if mat_scope == *key {
                        pin_json_before_image(
                            snap,
                            batch,
                            existing_json_pre,
                            SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE,
                            &mk,
                        )?;
                        for src in &mat.source_lineage {
                            if let bm_core::memory::SubjectSoulSourceRefV1::Perception(p) = src {
                                pin_source_ref_fences(snap, batch, existing_json_pre, p)?;
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// Validates explicit long-term control authority, selection authority immutability,
/// procedural experience/skill transitions, and perception graph closure on a governed batch.
/// Pins CAS preconditions for every non-mutated row consulted by the perception graph check.
pub(crate) fn validate_extended_governed_post_image_in_snapshot(
    snap: &dyn StorageSnapshot,
    scope: &StoreEventScope,
    batch: &mut WriteBatch,
    runtime_budget: &RuntimeBudgetReport,
    authorizer: Option<&LongTermControlRevisionAuthorizer>,
) -> Result<()> {
    validate_extended_governed_post_image_with_intake_in_snapshot(
        snap,
        scope,
        batch,
        runtime_budget,
        authorizer,
        None,
    )
}

pub(crate) fn validate_extended_governed_post_image_with_intake_in_snapshot(
    snap: &dyn StorageSnapshot,
    scope: &StoreEventScope,
    batch: &mut WriteBatch,
    runtime_budget: &RuntimeBudgetReport,
    authorizer: Option<&LongTermControlRevisionAuthorizer>,
    intake_proof: Option<&crate::runtime::procedural_store::selection::ProceduralIntakeProof>,
) -> Result<()> {
    validate_explicit_long_term_control_authorization(snap, batch, authorizer)?;
    assert_selection_authority_immutable_in_batch(batch, false)?;
    let touches_method_owner = batch.mutations.iter().any(|m| {
        matches!(
            m,
            Mutation::PutJson { namespace, .. }
                | Mutation::DeleteJson { namespace, .. }
                | Mutation::DeleteJsonIfPresent { namespace, .. }
                if matches!(
                    namespace.as_str(),
                    AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE
                        | AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE
                        | AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE
                )
        )
    });
    if touches_method_owner && batch.idempotency.is_none() {
        return Err(Error::config(
            "method_transaction_authority",
            "method owners require their exact governed transaction closure",
        ));
    }
    let exp_budget = AgentToolExperienceStoreBudget::from_runtime_budget(runtime_budget);
    validate_agent_tool_experience_post_image_in_snapshot(snap, scope, batch, exp_budget)?;
    validate_runtime_skill_owner_transitions_in_snapshot(snap, &batch.mutations)?;
    super::commit_validators::validate_governed_turn_intakes_in_snapshot(
        snap,
        batch,
        intake_proof,
    )?;

    let mut touches_perception = false;
    let mut touches_cross_plane = false;
    let mut tombstone_puts = BTreeSet::new();
    for m in &batch.mutations {
        let ns = match m {
            Mutation::PutJson { namespace, key, .. } => {
                if namespace == PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE {
                    tombstone_puts.insert(key.clone());
                }
                namespace.as_str()
            }
            Mutation::DeleteJson { namespace, .. }
            | Mutation::DeleteJsonIfPresent { namespace, .. }
            | Mutation::PutBlob { namespace, .. }
            | Mutation::DeleteBlob { namespace, .. }
            | Mutation::DeleteBlobIfPresent { namespace, .. } => namespace.as_str(),
            Mutation::AppendEvent(_) | Mutation::DeleteEventIfPresent { .. } => continue,
        };
        if ns.starts_with("perception_") || ns == PERCEPTION_MEDIA_NAMESPACE {
            touches_perception = true;
        } else if matches!(
            ns,
            CONVERSATION_TRANSCRIPT_TURN_NAMESPACE
                | LONG_TERM_HEAD_MANIFEST_NAMESPACE
                | LONG_TERM_VERSION_MATERIAL_NAMESPACE
                | SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE
                | SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE
                | SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE
        ) {
            touches_cross_plane = true;
        }
    }
    let mut needs_perception_check = touches_perception
        || (touches_cross_plane
            && !snap
                .list_json_keys_prefix_window(PERCEPTION_EPISODE_NAMESPACE, "", None, 1)?
                .is_empty());
    if !needs_perception_check && touches_cross_plane {
        for m in &batch.mutations {
            let ns = match m {
                Mutation::PutJson { namespace, .. }
                | Mutation::DeleteJson { namespace, .. }
                | Mutation::DeleteJsonIfPresent { namespace, .. } => namespace.as_str(),
                _ => continue,
            };
            if ns == SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE
                || ns == SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE
            {
                if !snap
                    .list_json_keys_prefix_window(
                        SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE,
                        "",
                        None,
                        1,
                    )?
                    .is_empty()
                {
                    needs_perception_check = true;
                    break;
                }
                continue;
            }
            if matches!(
                m,
                Mutation::DeleteJson { .. } | Mutation::DeleteJsonIfPresent { .. }
            ) && matches!(
                ns,
                CONVERSATION_TRANSCRIPT_TURN_NAMESPACE
                    | LONG_TERM_VERSION_MATERIAL_NAMESPACE
                    | SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE
            ) {
                needs_perception_check = true;
                break;
            }
            let Mutation::PutJson {
                namespace, value, ..
            } = m
            else {
                continue;
            };
            if namespace == CONVERSATION_TRANSCRIPT_TURN_NAMESPACE {
                let h: bm_core::memory::TranscriptTurnHeader =
                    bm_core::compact_runtime::json::from_value_ref(value).map_err(|e| {
                        Error::config("perception_cross_plane_decode", e.to_string())
                    })?;
                if !h.perception_source_uses.is_empty() || h.external_content_manifest.is_some() {
                    needs_perception_check = true;
                    break;
                }
            } else if namespace == LONG_TERM_VERSION_MATERIAL_NAMESPACE {
                let mat: bm_core::memory::LongTermMemoryVersionMaterial =
                    bm_core::compact_runtime::json::from_value_ref(value).map_err(|e| {
                        Error::config("perception_cross_plane_decode", e.to_string())
                    })?;
                if !mat.governed_content.perception_sources.is_empty() {
                    needs_perception_check = true;
                    break;
                }
            } else if namespace == SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE {
                let mat: bm_core::memory::SubjectSoulRevisionMaterialV1 =
                    bm_core::compact_runtime::json::from_value_ref(value).map_err(|e| {
                        Error::config("perception_cross_plane_decode", e.to_string())
                    })?;
                if mat
                    .source_lineage
                    .iter()
                    .any(|s| matches!(s, bm_core::memory::SubjectSoulSourceRefV1::Perception(_)))
                {
                    needs_perception_check = true;
                    break;
                }
            }
        }
    }
    if !needs_perception_check {
        return Ok(());
    }

    // Incremental immutability & tombstone guards on perception episodes.
    for m in &batch.mutations {
        match m {
            Mutation::PutJson {
                namespace,
                key,
                value,
            } if namespace == PERCEPTION_EPISODE_NAMESPACE => {
                if let Some(prev) = snap.get_json(namespace, key)? {
                    if prev != *value {
                        return Err(Error::conflict_code(
                            "perception_episode_immutable",
                            "perception episodes are immutable and cannot be overwritten",
                        ));
                    }
                }
            }
            Mutation::DeleteJson { namespace, key }
            | Mutation::DeleteJsonIfPresent { namespace, key }
                if namespace == PERCEPTION_EPISODE_NAMESPACE =>
            {
                if snap.get_json(namespace, key)?.is_some() && !tombstone_puts.contains(key) {
                    return Err(Error::config_code(
                        "perception_episode_tombstone_required",
                        "deleting a perception episode requires a matching tombstone in the same batch",
                    ));
                }
            }
            _ => {}
        }
    }

    let mut mutated_blob_keys = BTreeSet::new();
    let mut existing_json_pre = BTreeSet::new();
    let mut existing_blob_pre = BTreeSet::new();
    for pre in &batch.preconditions {
        match pre {
            Precondition::JsonExact { namespace, key, .. }
            | Precondition::JsonAbsent { namespace, key } => {
                existing_json_pre.insert((namespace.clone(), key.clone()));
            }
            Precondition::BlobExactSha256 { namespace, key, .. }
            | Precondition::BlobAbsent { namespace, key } => {
                existing_blob_pre.insert((namespace.clone(), key.clone()));
            }
            Precondition::JsonPrefixCount { .. } => {}
        }
    }
    pin_perception_cas_fences_in_snapshot(snap, batch, &mut existing_json_pre)?;

    let mut json = BTreeMap::new();
    for ns in [
        PERCEPTION_EPISODE_NAMESPACE,
        PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE,
        PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE,
        PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE,
        PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE,
        PERCEPTION_SOURCE_FENCE_NAMESPACE,
        PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE,
        PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE,
        PERCEPTION_TURN_TAINT_NAMESPACE,
        LONG_TERM_HEAD_MANIFEST_NAMESPACE,
        LONG_TERM_VERSION_MATERIAL_NAMESPACE,
        CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
        SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE,
        SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE,
        SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE,
    ] {
        for (k, v) in snap.list_json_prefix(ns, "")? {
            json.insert((ns.to_string(), k), v);
        }
    }
    let mut media_keys: BTreeSet<String> = snap
        .list_blob_keys_prefix(PERCEPTION_MEDIA_NAMESPACE, "")?
        .into_iter()
        .collect();
    let mut media_overlay: BTreeMap<String, Option<Vec<u8>>> = BTreeMap::new();
    for m in &batch.mutations {
        match m {
            Mutation::PutJson {
                namespace,
                key,
                value,
            } => {
                json.insert((namespace.clone(), key.clone()), value.clone());
            }
            Mutation::DeleteJson { namespace, key }
            | Mutation::DeleteJsonIfPresent { namespace, key } => {
                json.remove(&(namespace.clone(), key.clone()));
            }
            Mutation::PutBlob {
                namespace,
                key,
                bytes,
            } if namespace == PERCEPTION_MEDIA_NAMESPACE => {
                mutated_blob_keys.insert(key.clone());
                media_keys.insert(key.clone());
                media_overlay.insert(key.clone(), Some(bytes.clone()));
            }
            Mutation::DeleteBlob { namespace, key }
            | Mutation::DeleteBlobIfPresent { namespace, key }
                if namespace == PERCEPTION_MEDIA_NAMESPACE =>
            {
                mutated_blob_keys.insert(key.clone());
                media_keys.remove(key);
                media_overlay.insert(key.clone(), None);
            }
            _ => {}
        }
    }
    let mut blobs_to_pin: Vec<(String, [u8; 32])> = Vec::new();
    validate_perception_graph(&json, |owner| {
        if let Some(overlay) = media_overlay.get(&owner.key) {
            return verify_media_content(owner, overlay.as_deref());
        }
        let fetched = snap.get_blob(PERCEPTION_MEDIA_NAMESPACE, &owner.key)?;
        if let Some(bytes) = fetched.as_deref() {
            blobs_to_pin.push((owner.key.clone(), sha256_bytes(bytes)));
        }
        verify_media_content(owner, fetched.as_deref())
    })?;
    for (key, sha) in blobs_to_pin {
        let addr = (PERCEPTION_MEDIA_NAMESPACE.to_string(), key.clone());
        if !mutated_blob_keys.contains(&key) && existing_blob_pre.insert(addr) {
            batch.preconditions.push(Precondition::BlobExactSha256 {
                namespace: PERCEPTION_MEDIA_NAMESPACE.to_string(),
                key,
                expected_sha256: sha,
            });
        }
    }
    for media_key in &media_keys {
        verify_media_owner(media_key, |ep_key| {
            Ok(json
                .get(&(PERCEPTION_EPISODE_NAMESPACE.to_string(), ep_key.to_string()))
                .cloned())
        })?;
    }
    Ok(())
}
