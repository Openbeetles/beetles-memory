//! Reverse dependent graph validation, media verification, and dependency address expansion.

use std::collections::BTreeMap;

use bm_core::memory::{
    CanonicalTurnCommitmentV1, LongTermMemoryVersionMaterial, MemoryEvidenceAuthority,
    PerceptionEpisodeSourceRef, PerceptionReplyEvidenceV1, PerceptionSourceDependentEdgeV1,
    PerceptionSourceDependentKindV1, PerceptionSourceDependentsRootV1, PerceptionSourceRef,
    SubjectSoulLifecycleHeadV1, SubjectSoulLifecycleStateV1, SubjectSoulRevisionMaterialV1,
    SubjectSoulScopeManifestV1, SubjectSoulSourceRefV1, TranscriptTurnHeader,
    MAX_PERCEPTION_SOURCE_DEPENDENT_EDGES_V1,
};
use bm_core::Result;
use serde_json::Value;

use crate::runtime::recall_store::manifests::{
    control_plane_scope_manifest_key, ControlPlaneScopeManifest,
    CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE,
};
use crate::runtime::recall_store::LONG_TERM_VERSION_MATERIAL_NAMESPACE;
use crate::runtime::soul_store::keys::{
    SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE, SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE,
    SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE,
};
use crate::storage::schema::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE;

use super::episode_contract::{perception_episode_storage_key, perception_source_fence_key};
use super::replay_verify::{
    replay_owner_addresses, validate_replayed_source_in_map,
    validate_transcript_external_visual_inventory,
};
use super::types::{
    PerceptionEpisodeEvidenceV1, PerceptionEpisodeTombstoneV1, PerceptionHistoricalAuthorizationV1,
    PerceptionMediaOwnerRefV1, PerceptionSourceAuthorizationV1, PerceptionSourceEpisodeCountV1,
    PerceptionSourceFenceV1, PerceptionSourceRetentionBanV1, PerceptionTurnTaintV1,
};
use super::{
    invalid, sha256_prefixed, MEDIA_KEY_PREFIX, PERCEPTION_EPISODE_NAMESPACE,
    PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE, PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE,
    PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE, PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE,
    PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE, PERCEPTION_SOURCE_FENCE_NAMESPACE,
    PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE, PERCEPTION_TURN_TAINT_NAMESPACE,
};

pub(crate) fn live_soul_edges_for_source(
    json: &BTreeMap<(String, String), Value>,
    source: &PerceptionEpisodeSourceRef,
) -> Result<Vec<PerceptionSourceDependentEdgeV1>> {
    let source_lineage = SubjectSoulSourceRefV1::Perception(source.clone());
    let mut edges = Vec::new();
    for ((namespace, manifest_key), value) in json {
        if namespace != SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE {
            continue;
        }
        let manifest: SubjectSoulScopeManifestV1 =
            bm_core::compact_runtime::json::from_value_ref(value)
                .map_err(|error| invalid(error.to_string()))?;
        manifest
            .validate_contract()
            .map_err(|error| invalid(error.to_string()))?;
        if manifest.memory_space_id != source.memory_space_id
            || manifest.subject_id != source.subject_id
        {
            continue;
        }
        let head_value = json
            .get(&(
                SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.into(),
                manifest_key.clone(),
            ))
            .ok_or_else(|| invalid("visual Soul manifest lacks lifecycle head"))?;
        let head: SubjectSoulLifecycleHeadV1 =
            bm_core::compact_runtime::json::from_value_ref(head_value)
                .map_err(|error| invalid(error.to_string()))?;
        head.validate_contract()
            .map_err(|error| invalid(error.to_string()))?;
        if head.memory_space_id != manifest.memory_space_id
            || head.subject_id != manifest.subject_id
            || head.soul_id != manifest.soul_id
            || head.generation != manifest.generation
            || head.scope_manifest_digest != manifest.closure_digest
        {
            return Err(invalid("visual Soul head and manifest disagree"));
        }
        if head.state == SubjectSoulLifecycleStateV1::Deleted {
            continue;
        }
        let mut has_live_revision = false;
        for entry in &manifest.entries {
            if entry.namespace != SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE
                || !entry.source_lineage.contains(&source_lineage)
            {
                continue;
            }
            let material_value = json
                .get(&(entry.namespace.clone(), entry.physical_key.clone()))
                .ok_or_else(|| invalid("visual Soul revision material is missing"))?;
            let material: SubjectSoulRevisionMaterialV1 =
                bm_core::compact_runtime::json::from_value_ref(material_value)
                    .map_err(|error| invalid(error.to_string()))?;
            material
                .validate_contract()
                .map_err(|error| invalid(error.to_string()))?;
            if material.memory_space_id != manifest.memory_space_id
                || material.subject_id != manifest.subject_id
                || material.soul_id != manifest.soul_id
                || material.generation != manifest.generation
                || material.content_digest != entry.content_digest
                || material.source_lineage != entry.source_lineage
                || entry.revision != Some(material.revision)
            {
                return Err(invalid("visual Soul revision differs from manifest entry"));
            }
            if manifest.source_review.denies_revision(&material) {
                continue;
            }
            has_live_revision = true;
            edges.push(PerceptionSourceDependentEdgeV1 {
                kind: PerceptionSourceDependentKindV1::SoulRevision,
                memory_space_id: source.memory_space_id.clone(),
                subject_id: source.subject_id.clone(),
                relationship_id: None,
                owner_key: entry.physical_key.clone(),
                owner_revision: Some(material.revision),
                content_digest: format!("sha256:{}", material.content_digest),
            });
        }
        if has_live_revision {
            edges.push(PerceptionSourceDependentEdgeV1 {
                kind: PerceptionSourceDependentKindV1::SoulRoot,
                memory_space_id: source.memory_space_id.clone(),
                subject_id: source.subject_id.clone(),
                relationship_id: None,
                owner_key: manifest_key.clone(),
                owner_revision: Some(manifest.manifest_revision),
                content_digest: format!("sha256:{}", manifest.closure_digest),
            });
        }
    }
    Ok(edges)
}

pub(crate) struct EpisodeDependents<'a> {
    episode: &'a PerceptionEpisodeEvidenceV1,
    source: PerceptionEpisodeSourceRef,
    user_attachment_verified: bool,
    edges: Vec<PerceptionSourceDependentEdgeV1>,
}

impl<'a> EpisodeDependents<'a> {
    pub(crate) fn new(episode: &'a PerceptionEpisodeEvidenceV1) -> Result<Self> {
        let source = episode.source_ref()?;
        let mut expected = Vec::new();
        let user_attachment_verified = !matches!(
            episode.origin_ref,
            PerceptionSourceRef::UserAttachment { .. }
        );
        if let Some(media) = &episode.media {
            expected.push(PerceptionSourceDependentEdgeV1 {
                kind: PerceptionSourceDependentKindV1::MediaEvidence,
                memory_space_id: source.memory_space_id.clone(),
                subject_id: source.subject_id.clone(),
                relationship_id: source.relationship_id.clone(),
                owner_key: media.key.clone(),
                owner_revision: None,
                content_digest: media.sha256.clone(),
            });
        }
        Ok(Self {
            source,
            episode,
            edges: expected,
            user_attachment_verified,
        })
    }

    pub(crate) fn observe(
        &mut self,
        namespace: &str,
        owner_key: &str,
        value: &Value,
        json: &BTreeMap<(String, String), Value>,
    ) -> Result<()> {
        let source = &self.source;
        if namespace == CONVERSATION_TRANSCRIPT_TURN_NAMESPACE {
            let header: TranscriptTurnHeader =
                bm_core::compact_runtime::json::from_value_ref(value)
                    .map_err(|error| invalid(error.to_string()))?;
            if header.turn_phase.is_open() {
                return Ok(());
            }
            if header
                .perception_source_uses
                .iter()
                .any(|usage| &usage.source == source)
            {
                if header.key.memory_space_id != source.memory_space_id
                    || header.mounted_subject_id != source.subject_id
                {
                    return Err(invalid("snapshot visual Transcript crosses source scope"));
                }
                for usage in &header.perception_source_uses {
                    if &usage.source == source {
                        if let PerceptionReplyEvidenceV1::ReplayedOwner { owner } = &usage.delivery
                        {
                            validate_replayed_source_in_map(
                                json,
                                &usage.source,
                                owner,
                                header.mounted_relationship_id.as_deref(),
                            )?;
                        }
                    }
                }
                if let PerceptionSourceRef::UserAttachment { message_id, .. } =
                    &self.episode.origin_ref
                {
                    self.user_attachment_verified |=
                        header.settled_summary.as_ref().is_some_and(|summary| {
                            summary.message_refs.iter().any(|message| {
                                message.settlement.is_none()
                                    && message.message_id == *message_id
                                    && message.role == "user"
                                    && message.authority == MemoryEvidenceAuthority::UserAsserted
                            })
                        });
                }
                let content_digest = CanonicalTurnCommitmentV1::from_turn_header(&header)?
                    .perception_dependent_digest(header.lifecycle_state)?;
                self.edges.push(PerceptionSourceDependentEdgeV1 {
                    kind: PerceptionSourceDependentKindV1::TranscriptTurn,
                    memory_space_id: source.memory_space_id.clone(),
                    subject_id: source.subject_id.clone(),
                    relationship_id: source.relationship_id.clone(),
                    owner_key: owner_key.to_owned(),
                    owner_revision: Some(header.turn_seq),
                    content_digest,
                });
            }
        } else if namespace == LONG_TERM_VERSION_MATERIAL_NAMESPACE {
            let material: LongTermMemoryVersionMaterial =
                bm_core::compact_runtime::json::from_value_ref(value)
                    .map_err(|error| invalid(error.to_string()))?;
            if material
                .governed_content
                .perception_sources
                .contains(source)
            {
                if material.memory_space_id != source.memory_space_id {
                    return Err(invalid(
                        "snapshot visual long-term owner crosses source scope",
                    ));
                }
                self.edges.push(PerceptionSourceDependentEdgeV1 {
                    kind: PerceptionSourceDependentKindV1::LongTermOwnerRevision,
                    memory_space_id: source.memory_space_id.clone(),
                    subject_id: source.subject_id.clone(),
                    relationship_id: source.relationship_id.clone(),
                    owner_key: owner_key.to_owned(),
                    owner_revision: Some(material.owner_revision),
                    content_digest: format!("sha256:{}", material.content_digest),
                });
            }
        }
        if self.edges.len() > MAX_PERCEPTION_SOURCE_DEPENDENT_EDGES_V1 {
            return Err(invalid("visual source has too many actual dependents"));
        }
        Ok(())
    }

    pub(crate) fn finish(
        mut self,
        soul_authorities: &BTreeMap<(String, String), Value>,
    ) -> Result<PerceptionSourceDependentsRootV1> {
        if !self.user_attachment_verified {
            return Err(invalid(
                "snapshot user-shared visual lacks exact user message",
            ));
        }
        self.edges
            .extend(live_soul_edges_for_source(soul_authorities, &self.source)?);
        PerceptionSourceDependentsRootV1::new(self.source, self.edges)
    }
}

pub(crate) fn verify_media_content(
    owner: &PerceptionMediaOwnerRefV1,
    bytes: Option<&[u8]>,
) -> Result<()> {
    let bytes = bytes.ok_or_else(|| invalid("snapshot media owner blob is missing"))?;
    if bytes.len() != owner.byte_len || sha256_prefixed(bytes) != owner.sha256 {
        return Err(invalid("snapshot media blob differs from owner digest"));
    }
    Ok(())
}

pub(crate) fn verify_media_owner(
    key: &str,
    mut read: impl FnMut(&str) -> Result<Option<Value>>,
) -> Result<()> {
    let orphan = || invalid("snapshot has orphan perception media blob");
    let episode_key = key.strip_prefix(MEDIA_KEY_PREFIX).ok_or_else(orphan)?;
    let value = read(episode_key)?.ok_or_else(orphan)?;
    let episode: PerceptionEpisodeEvidenceV1 =
        bm_core::compact_runtime::json::from_value(value).map_err(|e| invalid(e.to_string()))?;
    if !episode.media.as_ref().is_some_and(|media| media.key == key) {
        return Err(orphan());
    }
    Ok(())
}

pub(crate) fn validate_perception_graph(
    json: &BTreeMap<(String, String), Value>,
    mut media: impl FnMut(&PerceptionMediaOwnerRefV1) -> Result<()>,
) -> Result<()> {
    let mut episodes = BTreeMap::<String, PerceptionEpisodeEvidenceV1>::new();
    let mut roots = BTreeMap::<String, PerceptionSourceDependentsRootV1>::new();
    let mut historical_authorizations =
        BTreeMap::<String, PerceptionHistoricalAuthorizationV1>::new();
    let mut active_counts = BTreeMap::<String, u64>::new();
    for ((namespace, key), value) in json {
        match namespace.as_str() {
            PERCEPTION_EPISODE_NAMESPACE => {
                let episode: PerceptionEpisodeEvidenceV1 =
                    bm_core::compact_runtime::json::from_value_ref(value)
                        .map_err(|error| invalid(error.to_string()))?;
                episode.validate_contract()?;
                if episode.key()? != *key {
                    return Err(invalid("snapshot episode physical key mismatch"));
                }
                let identity = perception_source_fence_key(
                    &episode.memory_space_id,
                    &episode.subject_id,
                    episode.relationship_id.as_deref(),
                    &episode.source,
                )?;
                *active_counts.entry(identity).or_default() += 1;
                episodes.insert(key.clone(), episode);
            }
            PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE => {
                let root: PerceptionSourceDependentsRootV1 =
                    bm_core::compact_runtime::json::from_value_ref(value)
                        .map_err(|error| invalid(error.to_string()))?;
                root.validate_contract()?;
                if perception_episode_storage_key(
                    &root.source.memory_space_id,
                    &root.source.subject_id,
                    &root.source.source,
                    &root.source.episode_id,
                )? != *key
                {
                    return Err(invalid("snapshot dependents root physical key mismatch"));
                }
                roots.insert(key.clone(), root);
            }
            PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE => {
                let tombstone: PerceptionEpisodeTombstoneV1 =
                    bm_core::compact_runtime::json::from_value_ref(value)
                        .map_err(|error| invalid(error.to_string()))?;
                tombstone.validate_contract()?;
                if tombstone.key()? != *key {
                    return Err(invalid("snapshot tombstone physical key mismatch"));
                }
            }
            PERCEPTION_SOURCE_FENCE_NAMESPACE => {
                let fence: PerceptionSourceFenceV1 =
                    bm_core::compact_runtime::json::from_value_ref(value)
                        .map_err(|error| invalid(error.to_string()))?;
                fence.validate_contract()?;
                if fence.key()? != *key {
                    return Err(invalid("snapshot source fence key mismatch"));
                }
            }
            PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE => {
                let auth: PerceptionSourceAuthorizationV1 =
                    bm_core::compact_runtime::json::from_value_ref(value)
                        .map_err(|error| invalid(error.to_string()))?;
                auth.validate_contract()?;
                if auth.key()? != *key {
                    return Err(invalid("snapshot source authorization key mismatch"));
                }
                if let Some(ban_value) = json.get(&(
                    PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE.into(),
                    key.clone(),
                )) {
                    let ban: PerceptionSourceRetentionBanV1 =
                        bm_core::compact_runtime::json::from_value_ref(ban_value)
                            .map_err(|error| invalid(error.to_string()))?;
                    ban.validate_contract()?;
                    if ban.key()? != *key || auth.retention_ceiling > ban.retention_ceiling {
                        return Err(invalid("snapshot live authorization exceeds source ban"));
                    }
                }
            }
            PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE => {
                let historical: PerceptionHistoricalAuthorizationV1 =
                    bm_core::compact_runtime::json::from_value_ref(value)
                        .map_err(|error| invalid(error.to_string()))?;
                historical.validate_contract()?;
                if historical.key()? != *key {
                    return Err(invalid("snapshot historical authorization key mismatch"));
                }
                historical_authorizations.insert(key.clone(), historical);
            }
            PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE => {
                let ban: PerceptionSourceRetentionBanV1 =
                    bm_core::compact_runtime::json::from_value_ref(value)
                        .map_err(|error| invalid(error.to_string()))?;
                ban.validate_contract()?;
                if ban.key()? != *key {
                    return Err(invalid("snapshot source ban key mismatch"));
                }
            }
            PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE => {
                let count: PerceptionSourceEpisodeCountV1 =
                    bm_core::compact_runtime::json::from_value_ref(value)
                        .map_err(|error| invalid(error.to_string()))?;
                count.validate_contract()?;
                if count.key()? != *key {
                    return Err(invalid("snapshot source count key mismatch"));
                }
            }
            PERCEPTION_TURN_TAINT_NAMESPACE => {
                let taint: PerceptionTurnTaintV1 =
                    bm_core::compact_runtime::json::from_value_ref(value)
                        .map_err(|error| invalid(error.to_string()))?;
                taint.validate_contract()?;
                if taint.key()? != *key {
                    return Err(invalid("snapshot perception turn taint key mismatch"));
                }
            }
            _ => {}
        }
    }
    let mut episode_refs = BTreeMap::<String, PerceptionEpisodeSourceRef>::new();
    for (key, episode) in &episodes {
        episode_refs.insert(key.clone(), episode.source_ref_validated()?);
    }
    for (key, episode) in &episodes {
        if json.contains_key(&(PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE.into(), key.clone())) {
            return Err(invalid("snapshot episode has tombstone"));
        }
        let source = episode_refs
            .get(key)
            .ok_or_else(|| invalid("snapshot episode lacks cached source ref"))?;
        let root = roots
            .get(key)
            .ok_or_else(|| invalid("snapshot episode lacks dependents root"))?;
        if root.source != *source {
            return Err(invalid("snapshot episode root differs from source"));
        }
        let identity = perception_source_fence_key(
            &episode.memory_space_id,
            &episode.subject_id,
            episode.relationship_id.as_deref(),
            &episode.source,
        )?;
        historical_authorizations
            .get(key)
            .ok_or_else(|| invalid("snapshot episode lacks historical authorization"))?
            .validate_episode(episode)?;
        let count_value = json
            .get(&(
                PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE.into(),
                identity.clone(),
            ))
            .ok_or_else(|| invalid("snapshot episode lacks source count"))?;
        let count: PerceptionSourceEpisodeCountV1 =
            bm_core::compact_runtime::json::from_value_ref(count_value)
                .map_err(|error| invalid(error.to_string()))?;
        if count.key()? != identity
            || count.active_count != active_counts.get(&identity).copied().unwrap_or(0)
        {
            return Err(invalid("snapshot episode count differs from active owners"));
        }
        if let Some(owner) = &episode.media {
            media(owner)?;
        }
        let mut expected = EpisodeDependents::new(episode)?;
        for ((ns, ok), ov) in json {
            expected.observe(ns, ok, ov, json)?;
        }
        if *root != expected.finish(json)? {
            return Err(invalid(
                "snapshot visual reverse source graph is incomplete",
            ));
        }
    }
    if roots.keys().any(|k| !episodes.contains_key(k)) {
        return Err(invalid("snapshot has orphan perception dependents root"));
    }
    if historical_authorizations
        .keys()
        .any(|k| !episodes.contains_key(k))
    {
        return Err(invalid("snapshot has orphan historical authorization"));
    }
    for ((namespace, key), value) in json {
        if namespace == CONVERSATION_TRANSCRIPT_TURN_NAMESPACE {
            let header: TranscriptTurnHeader =
                bm_core::compact_runtime::json::from_value_ref(value)
                    .map_err(|error| invalid(error.to_string()))?;
            if header.turn_phase.is_open() {
                continue;
            }
            validate_transcript_external_visual_inventory(json, &header)?;
            for usage in &header.perception_source_uses {
                let source = &usage.source;
                let ek = perception_episode_storage_key(
                    &source.memory_space_id,
                    &source.subject_id,
                    &source.source,
                    &source.episode_id,
                )?;
                if episode_refs.get(&ek) != Some(source) {
                    return Err(invalid("snapshot Transcript has dangling visual source"));
                }
            }
        } else if namespace == LONG_TERM_VERSION_MATERIAL_NAMESPACE {
            let material: LongTermMemoryVersionMaterial =
                bm_core::compact_runtime::json::from_value_ref(value)
                    .map_err(|error| invalid(error.to_string()))?;
            for source in &material.governed_content.perception_sources {
                let ek = perception_episode_storage_key(
                    &source.memory_space_id,
                    &source.subject_id,
                    &source.source,
                    &source.episode_id,
                )?;
                if episode_refs.get(&ek) != Some(source) {
                    return Err(invalid(
                        "snapshot long-term owner has dangling visual source",
                    ));
                }
            }
        } else if namespace == SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE {
            let material: SubjectSoulRevisionMaterialV1 =
                bm_core::compact_runtime::json::from_value_ref(value)
                    .map_err(|error| invalid(error.to_string()))?;
            let perception_sources: Vec<_> = material
                .source_lineage
                .iter()
                .filter_map(|s| match s {
                    SubjectSoulSourceRefV1::Perception(src) => Some(src),
                    _ => None,
                })
                .collect();
            if perception_sources.is_empty() {
                continue;
            }
            let scope_key = crate::runtime::soul_store::keys::subject_soul_scope_key(
                &material.memory_space_id,
                &material.subject_id,
                &material.soul_id,
            )?;
            let is_deleted = json
                .get(&(
                    SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.into(),
                    scope_key.clone(),
                ))
                .map(|raw| {
                    let head: SubjectSoulLifecycleHeadV1 =
                        bm_core::compact_runtime::json::from_value_ref(raw)
                            .map_err(|error| invalid(error.to_string()))?;
                    Ok::<bool, bm_core::Error>(head.state == SubjectSoulLifecycleStateV1::Deleted)
                })
                .transpose()?
                .unwrap_or(false);
            if is_deleted {
                continue;
            }
            let is_denied = json
                .get(&(SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.into(), scope_key))
                .map(|raw| {
                    let manifest: SubjectSoulScopeManifestV1 =
                        bm_core::compact_runtime::json::from_value_ref(raw)
                            .map_err(|error| invalid(error.to_string()))?;
                    Ok::<bool, bm_core::Error>(manifest.source_review.denies_revision(&material))
                })
                .transpose()?
                .unwrap_or(false);
            if is_denied {
                continue;
            }
            for source in perception_sources {
                let ek = perception_episode_storage_key(
                    &source.memory_space_id,
                    &source.subject_id,
                    &source.source,
                    &source.episode_id,
                )?;
                if episode_refs.get(&ek) != Some(source) {
                    return Err(invalid(
                        "snapshot Soul revision material has dangling visual source",
                    ));
                }
            }
        } else if namespace == PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE {
            let count: PerceptionSourceEpisodeCountV1 =
                bm_core::compact_runtime::json::from_value_ref(value)
                    .map_err(|error| invalid(error.to_string()))?;
            if count.active_count != active_counts.get(key).copied().unwrap_or(0) {
                return Err(invalid("snapshot source episode count is not exact"));
            }
        } else if namespace == PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE
            && active_counts.get(key).copied().unwrap_or(0) != 0
        {
            return Err(invalid("snapshot source ban retains active episodes"));
        }
    }
    Ok(())
}

pub(crate) fn perception_transaction_dependency_addresses(
    namespace: &str,
    value: &Value,
) -> Result<Vec<(String, String)>> {
    if namespace == CONVERSATION_TRANSCRIPT_TURN_NAMESPACE {
        let header: TranscriptTurnHeader = bm_core::compact_runtime::json::from_value_ref(value)
            .map_err(|error| invalid(error.to_string()))?;
        if header.turn_phase.is_open() {
            return Ok(Vec::new());
        }
        let mut addresses = Vec::new();
        for usage in &header.perception_source_uses {
            let source = &usage.source;
            let ek = perception_episode_storage_key(
                &source.memory_space_id,
                &source.subject_id,
                &source.source,
                &source.episode_id,
            )?;
            addresses.extend([
                (PERCEPTION_EPISODE_NAMESPACE.into(), ek.clone()),
                (PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE.into(), ek.clone()),
                (
                    PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE.into(),
                    ek.clone(),
                ),
                (PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE.into(), ek),
            ]);
            if let PerceptionReplyEvidenceV1::ReplayedOwner { owner } = &usage.delivery {
                addresses.extend(replay_owner_addresses(owner, source)?);
            }
        }
        return Ok(addresses);
    }
    if namespace == CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE {
        let manifest: ControlPlaneScopeManifest =
            bm_core::compact_runtime::json::from_value_ref(value)
                .map_err(|error| invalid(error.to_string()))?;
        return Ok(manifest
            .entries
            .into_iter()
            .filter(|entry| {
                entry.namespace == bm_core::memory::LONG_TERM_GOVERNANCE_POLICY_NAMESPACE
            })
            .map(|entry| (entry.namespace, entry.key))
            .collect());
    }
    if namespace == PERCEPTION_EPISODE_NAMESPACE {
        let episode: PerceptionEpisodeEvidenceV1 =
            bm_core::compact_runtime::json::from_value_ref(value)
                .map_err(|error| invalid(error.to_string()))?;
        episode.validate_contract()?;
        let identity_key = perception_source_fence_key(
            &episode.memory_space_id,
            &episode.subject_id,
            episode.relationship_id.as_deref(),
            &episode.source,
        )?;
        return Ok(vec![
            (
                PERCEPTION_SOURCE_FENCE_NAMESPACE.into(),
                identity_key.clone(),
            ),
            (
                PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE.into(),
                episode.key()?,
            ),
            (
                PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE.into(),
                identity_key.clone(),
            ),
            (
                PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE.into(),
                identity_key.clone(),
            ),
            (
                PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE.into(),
                identity_key,
            ),
        ]);
    }
    if namespace == PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE {
        let auth: PerceptionSourceAuthorizationV1 =
            bm_core::compact_runtime::json::from_value_ref(value)
                .map_err(|error| invalid(error.to_string()))?;
        auth.validate_contract()?;
        return Ok(vec![
            (PERCEPTION_SOURCE_FENCE_NAMESPACE.into(), auth.key()?),
            (
                PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE.into(),
                auth.key()?,
            ),
            (
                CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE.into(),
                control_plane_scope_manifest_key(&auth.memory_space_id, &auth.memory_space_id)?,
            ),
        ]);
    }
    if namespace == PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE {
        let hist: PerceptionHistoricalAuthorizationV1 =
            bm_core::compact_runtime::json::from_value_ref(value)
                .map_err(|error| invalid(error.to_string()))?;
        hist.validate_contract()?;
        return Ok(vec![
            (PERCEPTION_EPISODE_NAMESPACE.into(), hist.key()?),
            (PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE.into(), hist.key()?),
        ]);
    }
    if namespace == PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE {
        let ban: PerceptionSourceRetentionBanV1 =
            bm_core::compact_runtime::json::from_value_ref(value)
                .map_err(|error| invalid(error.to_string()))?;
        ban.validate_contract()?;
        return Ok(vec![(
            PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE.into(),
            ban.key()?,
        )]);
    }
    if namespace != PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE {
        return Ok(Vec::new());
    }
    let root: PerceptionSourceDependentsRootV1 =
        bm_core::compact_runtime::json::from_value_ref(value)
            .map_err(|error| invalid(error.to_string()))?;
    root.validate_contract()?;
    let mut addresses = vec![
        (
            PERCEPTION_EPISODE_NAMESPACE.into(),
            perception_episode_storage_key(
                &root.source.memory_space_id,
                &root.source.subject_id,
                &root.source.source,
                &root.source.episode_id,
            )?,
        ),
        (
            PERCEPTION_SOURCE_FENCE_NAMESPACE.into(),
            perception_source_fence_key(
                &root.source.memory_space_id,
                &root.source.subject_id,
                root.source.relationship_id.as_deref(),
                &root.source.source,
            )?,
        ),
    ];
    for edge in root.edges {
        let owner_namespace = match edge.kind {
            PerceptionSourceDependentKindV1::TranscriptTurn => {
                CONVERSATION_TRANSCRIPT_TURN_NAMESPACE
            }
            PerceptionSourceDependentKindV1::LongTermOwnerRevision => {
                LONG_TERM_VERSION_MATERIAL_NAMESPACE
            }
            _ => continue,
        };
        addresses.push((owner_namespace.into(), edge.owner_key));
    }
    Ok(addresses)
}
