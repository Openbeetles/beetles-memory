//! Incremental visual lineage, episode insert/delete, and dependents-root update validators.

use std::collections::{BTreeMap, BTreeSet};

use bm_core::memory::{
    CanonicalTurnCommitmentV1, LongTermMemoryVersionMaterial, MemoryEvidenceAuthority,
    PerceptionEpisodeSourceRef, PerceptionReplyEvidenceV1, PerceptionSourceDependentEdgeV1,
    PerceptionSourceDependentKindV1, PerceptionSourceDependentsRootV1, PerceptionSourceRef,
    SubjectSoulLifecycleHeadV1, SubjectSoulLifecycleStateV1, SubjectSoulRevisionMaterialV1,
    SubjectSoulScopeManifestV1, SubjectSoulSourceRefV1, TranscriptExternalContentUseV1,
    TranscriptTurnHeader,
};
use bm_core::Result;
use serde_json::Value;

use crate::runtime::recall_store::LONG_TERM_VERSION_MATERIAL_NAMESPACE;
use crate::runtime::soul_store::keys::{
    subject_soul_scope_key, SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE,
    SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE, SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE,
};
use crate::storage::schema::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE;
use crate::storage::types::{Mutation, StoreEventScope, WriteBatch};

use super::archive_and_verify::project_perception_historical_authorization;
use super::episode_contract::{perception_episode_storage_key, perception_source_fence_key};
use super::graph_and_replay::live_soul_edges_for_source;
use super::replay_verify::{
    validate_replayed_source_in_map, validate_transcript_external_visual_inventory,
};
use super::tx_source_state::{broad_blocked_in_map, policy_snapshot_from_map};
use super::types::{
    PerceptionEpisodeEvidenceV1, PerceptionEpisodeTombstoneV1, PerceptionHistoricalAuthorizationV1,
    PerceptionSourceAuthorizationV1, PerceptionSourceFenceV1, PerceptionSourceRetentionBanV1,
};
use super::{
    invalid, sha256_prefixed, PERCEPTION_EPISODE_NAMESPACE, PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE,
    PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE, PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE,
    PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE, PERCEPTION_SOURCE_FENCE_NAMESPACE,
    PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE,
};

#[derive(Default)]
pub(super) struct PerceptionGraphMutations<'a> {
    pub(super) episode_puts: BTreeSet<&'a str>,
    pub(super) episode_deletes: BTreeSet<&'a str>,
    pub(super) tombstone_puts: BTreeSet<&'a str>,
    pub(super) root_puts: BTreeSet<&'a str>,
    pub(super) root_deletes: BTreeSet<&'a str>,
    pub(super) historical_puts: BTreeSet<&'a str>,
    pub(super) historical_deletes: BTreeSet<&'a str>,
    pub(super) media_puts: BTreeSet<&'a str>,
    pub(super) media_deletes: BTreeSet<&'a str>,
}

impl PerceptionGraphMutations<'_> {
    pub(super) fn is_empty(&self) -> bool {
        self.episode_puts.is_empty()
            && self.episode_deletes.is_empty()
            && self.tombstone_puts.is_empty()
            && self.root_puts.is_empty()
            && self.root_deletes.is_empty()
            && self.historical_puts.is_empty()
            && self.historical_deletes.is_empty()
            && self.media_puts.is_empty()
            && self.media_deletes.is_empty()
    }

    pub(super) fn is_source_root_closed(&self, episode_key: &str) -> bool {
        self.root_puts.contains(episode_key)
            || (self.root_deletes.contains(episode_key)
                && self.episode_deletes.contains(episode_key)
                && self.tombstone_puts.contains(episode_key))
    }
}

fn live_episode_matches(
    after: &BTreeMap<(String, String), Value>,
    source: &PerceptionEpisodeSourceRef,
) -> Result<bool> {
    let ek = perception_episode_storage_key(
        &source.memory_space_id,
        &source.subject_id,
        &source.source,
        &source.episode_id,
    )?;
    if after.contains_key(&(PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE.into(), ek.clone())) {
        return Ok(false);
    }
    let Some(val) = after.get(&(PERCEPTION_EPISODE_NAMESPACE.into(), ek)) else {
        return Ok(false);
    };
    let ep: PerceptionEpisodeEvidenceV1 =
        bm_core::compact_runtime::json::from_value_ref(val).map_err(|e| invalid(e.to_string()))?;
    Ok(ep.source_ref().ok().as_ref() == Some(source))
}

fn append_live_long_term_edges(
    after: &BTreeMap<(String, String), Value>,
    source: &PerceptionEpisodeSourceRef,
    edges: &mut Vec<PerceptionSourceDependentEdgeV1>,
) -> Result<()> {
    for ((ns, key), val) in after {
        if ns != LONG_TERM_VERSION_MATERIAL_NAMESPACE || val.get("governed_content").is_none() {
            continue;
        }
        let mat: LongTermMemoryVersionMaterial =
            bm_core::compact_runtime::json::from_value_ref(val)
                .map_err(|e| invalid(e.to_string()))?;
        if !mat.governed_content.perception_sources.contains(source) {
            continue;
        }
        if mat.memory_space_id != source.memory_space_id {
            return Err(invalid(
                "snapshot visual long-term owner crosses source scope",
            ));
        }
        edges.push(PerceptionSourceDependentEdgeV1 {
            kind: PerceptionSourceDependentKindV1::LongTermOwnerRevision,
            memory_space_id: mat.memory_space_id.clone(),
            subject_id: source.subject_id.clone(),
            relationship_id: source.relationship_id.clone(),
            owner_key: key.clone(),
            owner_revision: Some(mat.owner_revision),
            content_digest: format!("sha256:{}", mat.content_digest),
        });
    }
    Ok(())
}

fn build_expected_dependents_edges(
    after: &BTreeMap<(String, String), Value>,
    episode: &PerceptionEpisodeEvidenceV1,
    require_user_attachment_owner: bool,
) -> Result<Vec<PerceptionSourceDependentEdgeV1>> {
    let source_ref = episode.source_ref()?;
    let mut edges: Vec<_> = episode
        .media
        .iter()
        .map(|media| PerceptionSourceDependentEdgeV1 {
            kind: PerceptionSourceDependentKindV1::MediaEvidence,
            memory_space_id: episode.memory_space_id.clone(),
            subject_id: episode.subject_id.clone(),
            relationship_id: episode.relationship_id.clone(),
            owner_key: media.key.clone(),
            owner_revision: None,
            content_digest: media.sha256.clone(),
        })
        .collect();
    let mut user_attachment_verified = !require_user_attachment_owner
        || !matches!(
            episode.origin_ref,
            PerceptionSourceRef::UserAttachment { .. }
        );
    for ((ns, owner_key), val) in after {
        if ns != CONVERSATION_TRANSCRIPT_TURN_NAMESPACE
            || (val.get("turn_phase").is_none() && val.get("perception_source_uses").is_none())
        {
            continue;
        }
        let header: TranscriptTurnHeader = bm_core::compact_runtime::json::from_value_ref(val)
            .map_err(|e| invalid(e.to_string()))?;
        if header.turn_phase.is_open()
            || !header
                .perception_source_uses
                .iter()
                .any(|u| u.source == source_ref)
        {
            continue;
        }
        if header.key.memory_space_id != source_ref.memory_space_id
            || header.mounted_subject_id != source_ref.subject_id
        {
            return Err(invalid(
                "snapshot visual transcript turn crosses source scope",
            ));
        }
        for usage in &header.perception_source_uses {
            if usage.source == source_ref {
                if let PerceptionReplyEvidenceV1::ReplayedOwner { owner } = &usage.delivery {
                    validate_replayed_source_in_map(
                        after,
                        &usage.source,
                        owner,
                        header.mounted_relationship_id.as_deref(),
                    )?;
                }
            }
        }
        if require_user_attachment_owner {
            if let PerceptionSourceRef::UserAttachment { message_id, .. } = &episode.origin_ref {
                user_attachment_verified |= header.settled_summary.as_ref().is_some_and(|s| {
                    s.message_refs.iter().any(|m| {
                        m.settlement.is_none()
                            && m.message_id == *message_id
                            && m.role == "user"
                            && m.authority == MemoryEvidenceAuthority::UserAsserted
                    })
                });
            }
        }
        let digest = CanonicalTurnCommitmentV1::from_turn_header(&header)?
            .perception_dependent_digest(header.lifecycle_state)?;
        edges.push(PerceptionSourceDependentEdgeV1 {
            kind: PerceptionSourceDependentKindV1::TranscriptTurn,
            memory_space_id: header.key.memory_space_id.clone(),
            subject_id: header.mounted_subject_id.clone(),
            relationship_id: episode.relationship_id.clone(),
            owner_key: owner_key.clone(),
            owner_revision: Some(header.turn_seq),
            content_digest: digest,
        });
    }
    if !user_attachment_verified {
        return Err(invalid(
            "user-shared episode has no exact user message owner",
        ));
    }
    append_live_long_term_edges(after, &source_ref, &mut edges)?;
    edges.extend(live_soul_edges_for_source(after, &source_ref)?);
    Ok(edges)
}

pub(super) fn validate_visual_lineage_mutations(
    batch: &WriteBatch,
    before: &BTreeMap<(String, String), Value>,
    after: &BTreeMap<(String, String), Value>,
    mutations: &PerceptionGraphMutations<'_>,
) -> Result<()> {
    let mut soul_sources = BTreeSet::<PerceptionEpisodeSourceRef>::new();
    for m in &batch.mutations {
        let (ns, key) = match m {
            Mutation::PutJson { namespace, key, .. }
            | Mutation::DeleteJson { namespace, key }
            | Mutation::DeleteJsonIfPresent { namespace, key } => (namespace.as_str(), key),
            _ => continue,
        };
        if ns == LONG_TERM_VERSION_MATERIAL_NAMESPACE {
            let old = before
                .get(&(ns.into(), key.clone()))
                .filter(|v| v.get("governed_content").is_some())
                .map(
                    bm_core::compact_runtime::json::from_value_ref::<LongTermMemoryVersionMaterial>,
                )
                .transpose()
                .map_err(|e| invalid(e.to_string()))?;
            let new = after
                .get(&(ns.into(), key.clone()))
                .map(
                    bm_core::compact_runtime::json::from_value_ref::<LongTermMemoryVersionMaterial>,
                )
                .transpose()
                .map_err(|e| invalid(e.to_string()))?;
            if let Some(mat) = &new {
                for src in &mat.governed_content.perception_sources {
                    if mat.memory_space_id != src.memory_space_id {
                        return Err(invalid(
                            "snapshot visual long-term owner crosses source scope",
                        ));
                    }
                    if !live_episode_matches(after, src)? {
                        return Err(invalid(
                            "snapshot long-term owner has dangling visual source",
                        ));
                    }
                }
            }
            fn lt_sig(
                x: &LongTermMemoryVersionMaterial,
            ) -> (&str, u64, &str, &[PerceptionEpisodeSourceRef]) {
                (
                    x.memory_space_id.as_str(),
                    x.owner_revision,
                    x.content_digest.as_str(),
                    &x.governed_content.perception_sources,
                )
            }
            if old.as_ref().map(lt_sig) != new.as_ref().map(lt_sig) {
                for src in old
                    .into_iter()
                    .chain(new)
                    .flat_map(|x| x.governed_content.perception_sources)
                {
                    let ek = perception_episode_storage_key(
                        &src.memory_space_id,
                        &src.subject_id,
                        &src.source,
                        &src.episode_id,
                    )?;
                    if !mutations.is_source_root_closed(&ek) {
                        return Err(invalid(
                            "long-term visual lineage changed without its dependents root",
                        ));
                    }
                }
            }
        } else if ns == CONVERSATION_TRANSCRIPT_TURN_NAMESPACE {
            let old = before
                .get(&(ns.into(), key.clone()))
                .filter(|v| {
                    v.get("turn_phase").is_some() || v.get("perception_source_uses").is_some()
                })
                .map(bm_core::compact_runtime::json::from_value_ref::<TranscriptTurnHeader>)
                .transpose()
                .map_err(|e| invalid(e.to_string()))?
                .filter(|h| h.turn_phase.is_settled());
            let new = after
                .get(&(ns.into(), key.clone()))
                .map(bm_core::compact_runtime::json::from_value_ref::<TranscriptTurnHeader>)
                .transpose()
                .map_err(|e| invalid(e.to_string()))?
                .filter(|h| h.turn_phase.is_settled());
            if let Some(header) = &new {
                validate_transcript_external_visual_inventory(after, header)?;
                for u in &header.perception_source_uses {
                    if header.key.memory_space_id != u.source.memory_space_id
                        || header.mounted_subject_id != u.source.subject_id
                    {
                        return Err(invalid("snapshot visual Transcript crosses source scope"));
                    }
                    if !live_episode_matches(after, &u.source)? {
                        return Err(invalid("snapshot Transcript has dangling visual source"));
                    }
                }
                if let Some(manifest) = &header.external_content_manifest {
                    for u in &manifest.uses {
                        let TranscriptExternalContentUseV1::Visual { source, .. } = u else {
                            continue;
                        };
                        let previously_attested = old.as_ref().is_some_and(|prev| {
                            prev.external_content_manifest
                                .as_ref()
                                .is_some_and(|p| p.uses.contains(u))
                        });
                        let ek = perception_episode_storage_key(
                            &source.memory_space_id,
                            &source.subject_id,
                            &source.source,
                            &source.episode_id,
                        )?;
                        if !previously_attested && !mutations.episode_puts.contains(ek.as_str()) {
                            return Err(invalid(
                                "fresh host visual claim lacks same-batch episode",
                            ));
                        }
                    }
                }
            }
            let has_visual = old
                .as_ref()
                .is_some_and(|r| !r.perception_source_uses.is_empty())
                || new
                    .as_ref()
                    .is_some_and(|r| !r.perception_source_uses.is_empty());
            let edge_changed = if has_visual {
                let turn_sig = |h: &TranscriptTurnHeader| -> Result<_> {
                    let digest = CanonicalTurnCommitmentV1::from_turn_header(h)?
                        .perception_dependent_digest(h.lifecycle_state)?;
                    Ok((
                        h.key.memory_space_id.clone(),
                        h.mounted_subject_id.clone(),
                        h.mounted_relationship_id.clone(),
                        h.turn_seq,
                        digest,
                        h.perception_source_uses.clone(),
                    ))
                };
                old.as_ref().map(turn_sig).transpose()? != new.as_ref().map(turn_sig).transpose()?
            } else {
                false
            };
            if edge_changed {
                if let Some(rec) = &new {
                    for u in &rec.perception_source_uses {
                        if let PerceptionReplyEvidenceV1::ReplayedOwner { owner } = &u.delivery {
                            validate_replayed_source_in_map(
                                after,
                                &u.source,
                                owner,
                                rec.mounted_relationship_id.as_deref(),
                            )?;
                        }
                    }
                }
                for u in old
                    .into_iter()
                    .chain(new)
                    .flat_map(|r| r.perception_source_uses)
                {
                    let ek = perception_episode_storage_key(
                        &u.source.memory_space_id,
                        &u.source.subject_id,
                        &u.source.source,
                        &u.source.episode_id,
                    )?;
                    if !mutations.is_source_root_closed(&ek) {
                        return Err(invalid(
                            "Transcript visual lineage changed without its dependents root",
                        ));
                    }
                }
            }
        }
    }
    for ((ns, _), val) in before.iter().chain(after.iter()) {
        if ns == SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE {
            let mat: SubjectSoulRevisionMaterialV1 =
                bm_core::compact_runtime::json::from_value_ref(val)
                    .map_err(|e| invalid(e.to_string()))?;
            for src in mat.source_lineage {
                if let SubjectSoulSourceRefV1::Perception(p) = src {
                    soul_sources.insert(p);
                }
            }
        }
    }
    for ((ns, _), val) in after {
        if ns != SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE {
            continue;
        }
        let mat: SubjectSoulRevisionMaterialV1 =
            bm_core::compact_runtime::json::from_value_ref(val)
                .map_err(|e| invalid(e.to_string()))?;
        let p_sources: Vec<_> = mat
            .source_lineage
            .iter()
            .filter_map(|s| match s {
                SubjectSoulSourceRefV1::Perception(p) => Some(p),
                _ => None,
            })
            .collect();
        if p_sources.is_empty() {
            continue;
        }
        let scope_key =
            subject_soul_scope_key(&mat.memory_space_id, &mat.subject_id, &mat.soul_id)?;
        let is_deleted = after
            .get(&(
                SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.into(),
                scope_key.clone(),
            ))
            .map(|raw| {
                bm_core::compact_runtime::json::from_value_ref::<SubjectSoulLifecycleHeadV1>(raw)
                    .map(|h| h.state == SubjectSoulLifecycleStateV1::Deleted)
                    .map_err(|e| invalid(e.to_string()))
            })
            .transpose()?
            .unwrap_or(false);
        if is_deleted {
            continue;
        }
        let is_denied = after
            .get(&(SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.into(), scope_key))
            .map(|raw| {
                bm_core::compact_runtime::json::from_value_ref::<SubjectSoulScopeManifestV1>(raw)
                    .map(|m| m.source_review.denies_revision(&mat))
                    .map_err(|e| invalid(e.to_string()))
            })
            .transpose()?
            .unwrap_or(false);
        if is_denied {
            continue;
        }
        for src in p_sources {
            if mat.memory_space_id != src.memory_space_id || mat.subject_id != src.subject_id {
                return Err(invalid(
                    "snapshot Soul revision material crosses visual source scope",
                ));
            }
            if !live_episode_matches(after, src)? {
                return Err(invalid(
                    "snapshot Soul revision material has dangling visual source",
                ));
            }
        }
    }
    for src in soul_sources {
        if live_soul_edges_for_source(before, &src)? != live_soul_edges_for_source(after, &src)? {
            let ek = perception_episode_storage_key(
                &src.memory_space_id,
                &src.subject_id,
                &src.source,
                &src.episode_id,
            )?;
            if !mutations.is_source_root_closed(&ek) {
                return Err(invalid(
                    "Soul visual lineage changed without its dependents root",
                ));
            }
        }
    }
    Ok(())
}

pub(super) fn validate_episode_puts(
    scope: &StoreEventScope,
    before: &BTreeMap<(String, String), Value>,
    after: &BTreeMap<(String, String), Value>,
    mutated_blobs: &BTreeMap<String, Option<Vec<u8>>>,
    mutations: &mut PerceptionGraphMutations<'_>,
    max_entries: usize,
) -> Result<()> {
    for &key in &mutations.episode_puts {
        if before.contains_key(&(PERCEPTION_EPISODE_NAMESPACE.into(), key.into()))
            || after.contains_key(&(PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE.into(), key.into()))
        {
            return Err(invalid("episode owner is immutable or withdrawn"));
        }
        let val = after
            .get(&(PERCEPTION_EPISODE_NAMESPACE.into(), key.into()))
            .ok_or_else(|| invalid("episode post-image is absent"))?;
        let ep: PerceptionEpisodeEvidenceV1 = bm_core::compact_runtime::json::from_value_ref(val)
            .map_err(|e| invalid(e.to_string()))?;
        ep.validate_contract()?;
        if ep.key()? != key
            || ep.memory_space_id != scope.memory_space_id
            || ep.subject_id != scope.subject_id
        {
            return Err(invalid("episode owner differs from transaction scope"));
        }
        let fk = perception_source_fence_key(
            &ep.memory_space_id,
            &ep.subject_id,
            ep.relationship_id.as_deref(),
            &ep.source,
        )?;
        if let Some(fv) = after.get(&(PERCEPTION_SOURCE_FENCE_NAMESPACE.into(), fk.clone())) {
            let fence: PerceptionSourceFenceV1 = bm_core::compact_runtime::json::from_value_ref(fv)
                .map_err(|e| invalid(e.to_string()))?;
            fence.validate_contract()?;
            if fence.key()? != fk
                || (ep.source.source_generation, ep.revoke_epoch) <= fence.revoked_tuple()
            {
                return Err(invalid("episode source generation was durably withdrawn"));
            }
        }
        let av = after
            .get(&(PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE.into(), fk.clone()))
            .ok_or_else(|| invalid("episode source lacks durable authorization"))?;
        let auth: PerceptionSourceAuthorizationV1 =
            bm_core::compact_runtime::json::from_value_ref(av)
                .map_err(|e| invalid(e.to_string()))?;
        auth.validate_contract()?;
        if auth.key()? != fk
            || auth.source != ep.source
            || auth.source_kind != ep.source_kind
            || auth.revoke_epoch != ep.revoke_epoch
            || auth.authorization_generation != ep.authorization_generation
            || ep.retention_ceiling > auth.retention_ceiling
            || !auth.user_consent_attested
            || (
                auth.policy_manifest_revision,
                auth.policy_manifest_digest.clone(),
            ) != policy_snapshot_from_map(after, &ep.memory_space_id, max_entries)?
            || broad_blocked_in_map(
                after,
                &ep.memory_space_id,
                &ep.subject_id,
                auth.updated_at_unix_secs,
                max_entries,
            )?
        {
            return Err(invalid("episode exceeds durable source authorization"));
        }
        let hv = after
            .get(&(
                PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE.into(),
                key.into(),
            ))
            .ok_or_else(|| invalid("new episode lacks historical authorization"))?;
        let hist: PerceptionHistoricalAuthorizationV1 =
            bm_core::compact_runtime::json::from_value_ref(hv)
                .map_err(|e| invalid(e.to_string()))?;
        if before.contains_key(&(
            PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE.into(),
            key.into(),
        )) || hist != project_perception_historical_authorization(&ep, &auth)?
        {
            return Err(invalid(
                "new episode historical authorization differs from active",
            ));
        }
        if let Some(bv) = after.get(&(PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE.into(), fk.clone()))
        {
            let ban: PerceptionSourceRetentionBanV1 =
                bm_core::compact_runtime::json::from_value_ref(bv)
                    .map_err(|e| invalid(e.to_string()))?;
            ban.validate_contract()?;
            if ban.key()? != fk || ep.retention_ceiling > ban.retention_ceiling {
                return Err(invalid("episode exceeds source identity retention ban"));
            }
        }
        if let Some(media) = &ep.media {
            if !mutations.media_puts.remove(media.key.as_str()) {
                return Err(invalid("episode media blob is not in the same transaction"));
            }
            let bytes = mutated_blobs
                .get(&media.key)
                .and_then(Option::as_deref)
                .ok_or_else(|| invalid("episode media post-image is absent"))?;
            if bytes.len() != media.byte_len || sha256_prefixed(bytes) != media.sha256 {
                return Err(invalid("episode media bytes differ from owner digest"));
            }
        }
        if !mutations.root_puts.remove(key) {
            return Err(invalid("episode insert lacks a dependents root"));
        }
        let rv = after
            .get(&(PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE.into(), key.into()))
            .ok_or_else(|| invalid("dependents root post-image is absent"))?;
        let root: PerceptionSourceDependentsRootV1 =
            bm_core::compact_runtime::json::from_value_ref(rv)
                .map_err(|e| invalid(e.to_string()))?;
        root.validate_contract()?;
        let expected = PerceptionSourceDependentsRootV1::new(
            ep.source_ref()?,
            build_expected_dependents_edges(after, &ep, true)?,
        )?;
        if root != expected {
            return Err(invalid(
                "new dependents root differs from exact episode owners",
            ));
        }
    }
    Ok(())
}

pub(super) fn validate_dependents_root_updates(
    before: &BTreeMap<(String, String), Value>,
    after: &BTreeMap<(String, String), Value>,
    mutations: &mut PerceptionGraphMutations<'_>,
) -> Result<()> {
    for key in std::mem::take(&mut mutations.root_puts) {
        let before_ep = before
            .get(&(PERCEPTION_EPISODE_NAMESPACE.into(), key.into()))
            .ok_or_else(|| invalid("dependents update lacks an existing episode"))?;
        if after.get(&(PERCEPTION_EPISODE_NAMESPACE.into(), key.into())) != Some(before_ep) {
            return Err(invalid("dependents update cannot change episode owner"));
        }
        let ep: PerceptionEpisodeEvidenceV1 =
            bm_core::compact_runtime::json::from_value_ref(before_ep)
                .map_err(|e| invalid(e.to_string()))?;
        ep.validate_contract()?;
        if ep.key()? != key {
            return Err(invalid("dependents update episode key mismatch"));
        }
        let before_root = before
            .get(&(PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE.into(), key.into()))
            .ok_or_else(|| invalid("dependents update lacks an existing root"))?;
        let old: PerceptionSourceDependentsRootV1 =
            bm_core::compact_runtime::json::from_value_ref(before_root)
                .map_err(|e| invalid(e.to_string()))?;
        old.validate_contract()?;
        let source_ref = ep.source_ref_validated()?;
        if old.source != source_ref {
            return Err(invalid("dependents update source differs from episode"));
        }
        let after_root = after
            .get(&(PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE.into(), key.into()))
            .ok_or_else(|| invalid("dependents update post-image is absent"))?;
        let new: PerceptionSourceDependentsRootV1 =
            bm_core::compact_runtime::json::from_value_ref(after_root)
                .map_err(|e| invalid(e.to_string()))?;
        new.validate_contract()?;
        let expected = PerceptionSourceDependentsRootV1::new(
            source_ref,
            build_expected_dependents_edges(after, &ep, false)?,
        )?;
        if new != expected {
            return Err(invalid(
                "dependents update does not match exact live owners",
            ));
        }
    }
    Ok(())
}

pub(super) fn validate_episode_deletes(
    scope: &StoreEventScope,
    before: &BTreeMap<(String, String), Value>,
    after: &BTreeMap<(String, String), Value>,
    mutated_blobs: &BTreeMap<String, Option<Vec<u8>>>,
    mutations: &mut PerceptionGraphMutations<'_>,
) -> Result<()> {
    for &key in &mutations.episode_deletes {
        let val = before
            .get(&(PERCEPTION_EPISODE_NAMESPACE.into(), key.into()))
            .ok_or_else(|| invalid("episode delete lacks a typed before-image"))?;
        let ep: PerceptionEpisodeEvidenceV1 = bm_core::compact_runtime::json::from_value_ref(val)
            .map_err(|e| invalid(e.to_string()))?;
        ep.validate_contract()?;
        if ep.key()? != key
            || ep.memory_space_id != scope.memory_space_id
            || ep.subject_id != scope.subject_id
        {
            return Err(invalid("episode delete differs from transaction scope"));
        }
        let fk = perception_source_fence_key(
            &ep.memory_space_id,
            &ep.subject_id,
            ep.relationship_id.as_deref(),
            &ep.source,
        )?;
        let fv = after
            .get(&(PERCEPTION_SOURCE_FENCE_NAMESPACE.into(), fk.clone()))
            .ok_or_else(|| invalid("episode delete lacks durable source fence"))?;
        let fence: PerceptionSourceFenceV1 = bm_core::compact_runtime::json::from_value_ref(fv)
            .map_err(|e| invalid(e.to_string()))?;
        fence.validate_contract()?;
        if fence.key()? != fk
            || fence.revoked_tuple() < (ep.source.source_generation, ep.revoke_epoch)
        {
            return Err(invalid("episode delete lacks advanced source fence"));
        }
        if !mutations.tombstone_puts.remove(key) {
            return Err(invalid("episode delete lacks a durable tombstone"));
        }
        let tv = after
            .get(&(PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE.into(), key.into()))
            .ok_or_else(|| invalid("episode tombstone post-image is absent"))?;
        let tomb: PerceptionEpisodeTombstoneV1 = bm_core::compact_runtime::json::from_value_ref(tv)
            .map_err(|e| invalid(e.to_string()))?;
        tomb.validate_contract()?;
        let source_ref = ep.source_ref()?;
        if tomb.key()? != key
            || tomb.memory_space_id != ep.memory_space_id
            || tomb.subject_id != ep.subject_id
            || tomb.source != ep.source
            || tomb.episode_id != ep.episode_id
            || tomb.revoke_epoch != ep.revoke_epoch
            || tomb.withdrawn_content_digest != source_ref.content_digest
        {
            return Err(invalid("episode tombstone differs from withdrawn source"));
        }
        if !mutations.root_deletes.remove(key) {
            return Err(invalid("episode delete lacks dependents root deletion"));
        }
        let rv = before
            .get(&(PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE.into(), key.into()))
            .ok_or_else(|| invalid("episode delete lacks dependents before-image"))?;
        let root: PerceptionSourceDependentsRootV1 =
            bm_core::compact_runtime::json::from_value_ref(rv)
                .map_err(|e| invalid(e.to_string()))?;
        root.validate_contract()?;
        if root.source != source_ref
            || after.contains_key(&(PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE.into(), key.into()))
        {
            return Err(invalid("episode delete has unresolved dependents"));
        }
        for ((ns, _), v) in after {
            if ns != CONVERSATION_TRANSCRIPT_TURN_NAMESPACE
                || (v.get("turn_phase").is_none() && v.get("perception_source_uses").is_none())
            {
                continue;
            }
            let header: TranscriptTurnHeader = bm_core::compact_runtime::json::from_value_ref(v)
                .map_err(|e| invalid(e.to_string()))?;
            if header.turn_phase.is_settled()
                && header
                    .perception_source_uses
                    .iter()
                    .any(|u| u.source == source_ref)
            {
                return Err(invalid("episode delete leaves a live Transcript dependent"));
            }
        }
        let mut live_lt = Vec::new();
        append_live_long_term_edges(after, &source_ref, &mut live_lt)?;
        if !live_lt.is_empty() || !live_soul_edges_for_source(after, &source_ref)?.is_empty() {
            return Err(invalid("episode delete leaves a live derived dependent"));
        }
        if let Some(media) = &ep.media {
            if !mutations.media_deletes.remove(media.key.as_str()) {
                return Err(invalid("episode media is not deleted atomically"));
            }
            if mutated_blobs
                .get(&media.key)
                .and_then(Option::as_ref)
                .is_some()
            {
                return Err(invalid("episode media remains after deletion"));
            }
        }
    }
    Ok(())
}
