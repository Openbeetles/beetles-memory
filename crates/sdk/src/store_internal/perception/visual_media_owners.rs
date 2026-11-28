#![allow(unused_imports)]
use super::*;

pub(crate) fn decode_episode_source_identity(
    value: &serde_json::Value,
) -> Result<(PerceptionEpisodeSourceRef, String, String)> {
    let episode: PerceptionEpisodeEvidenceV1 =
        bm_core::compact_runtime::json::from_value(value.clone())
            .map_err(|error| invalid(error.to_string()))?;
    Ok((
        episode.source_ref()?,
        episode.memory_space_id,
        episode.subject_id,
    ))
}

impl StorePlatform {
    pub(crate) fn assert_perception_episode_replay_allowed_observation(
        &self,
        source: &PerceptionEpisodeSourceRef,
    ) -> Result<Option<VisualObservation>> {
        self.assert_perception_episode_replay_allowed(source)
            .map(|episode| episode.observation)
    }

    pub(crate) fn load_durable_perception_observation_for_long_term(
        &self,
        source: &PerceptionEpisodeSourceRef,
        memory_space_id: &str,
        mounted_subject_id: &str,
        mounted_relationship_id: Option<&str>,
        preconditions: &mut Vec<StoreJsonPrecondition>,
    ) -> Result<(VisualObservation, PerceptionSourceKind)> {
        source.validate_contract()?;
        if source.memory_space_id != memory_space_id
            || source.subject_id != mounted_subject_id
            || source.relationship_id.as_deref() != mounted_relationship_id
        {
            return Err(Error::config(
                "long_term_perception_source",
                "perception source belongs to another mounted subject",
            ));
        }
        let key = perception_episode_storage_key(
            &source.memory_space_id,
            &source.subject_id,
            &source.source,
            &source.episode_id,
        )?;
        let value = self
            .read_json_docs_by_keys(PERCEPTION_EPISODE_NAMESPACE, std::slice::from_ref(&key))?
            .into_iter()
            .next()
            .map(|document| document.value)
            .ok_or_else(|| {
                Error::config(
                    "long_term_perception_source",
                    "episode owner is unavailable",
                )
            })?;
        let episode: PerceptionEpisodeEvidenceV1 =
            bm_core::compact_runtime::json::from_value(value.clone())
                .map_err(|error| Error::config("long_term_perception_source", error.to_string()))?;
        if episode.source_ref()? != *source
            || episode.retention_ceiling < PerceptionRetentionCeiling::DurableSemantic
        {
            return Err(Error::config(
                "long_term_perception_source",
                "episode digest or retention differs",
            ));
        }
        if !self
            .read_json_docs_by_keys(
                PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE,
                std::slice::from_ref(&key),
            )?
            .is_empty()
        {
            return Err(Error::config(
                "long_term_perception_source",
                "episode was withdrawn",
            ));
        }
        let observation = episode.observation.ok_or_else(|| {
            Error::config(
                "long_term_perception_source",
                "episode has no Beetle observation",
            )
        })?;
        crate::store_internal::merge_json_preconditions(
            preconditions,
            vec![
                StoreJsonPrecondition::Exact {
                    namespace: PERCEPTION_EPISODE_NAMESPACE.to_string(),
                    key: key.clone(),
                    value,
                },
                StoreJsonPrecondition::Absent {
                    namespace: PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE.to_string(),
                    key,
                },
            ],
        )?;
        Ok((observation, episode.source_kind))
    }
}

pub(crate) fn scoped_visual_media_owners(
    scope: &crate::StoreScopedProjectionScope,
    docs: &[crate::StoreSnapshotJsonDoc],
) -> Result<BTreeMap<String, PerceptionMediaOwnerRefV1>> {
    use bm_core::memory::{PerceptionSourceDependentKindV1, PerceptionSourceDependentsRootV1};
    let roots = docs
        .iter()
        .filter(|doc| doc.namespace == PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE)
        .map(|doc| (doc.key.as_str(), &doc.value))
        .collect::<BTreeMap<_, _>>();
    if roots.len()
        != docs
            .iter()
            .filter(|doc| doc.namespace == PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE)
            .count()
    {
        return Err(Error::config(
            "store_scoped_visual_media",
            "duplicate source root in selected projection",
        ));
    }
    let mut owners = BTreeMap::new();
    let mut episode_keys = BTreeSet::new();
    for doc in docs
        .iter()
        .filter(|doc| doc.namespace == PERCEPTION_EPISODE_NAMESPACE)
    {
        let episode: PerceptionEpisodeEvidenceV1 =
            bm_core::compact_runtime::json::from_value(doc.value.clone())
                .map_err(|error| Error::config("store_scoped_visual_media", error.to_string()))?;
        episode.validate_contract()?;
        if episode.key()? != doc.key
            || episode.memory_space_id != scope.memory_space_id
            || scope.mounted_subject_id() != Some(episode.subject_id.as_str())
        {
            return Err(Error::config(
                "store_scoped_visual_media",
                "visual episode escapes the selected subject scope",
            ));
        }
        if !episode_keys.insert(doc.key.as_str()) {
            return Err(Error::config(
                "store_scoped_visual_media",
                "duplicate visual episode in selected projection",
            ));
        }
        let root_value = roots.get(doc.key.as_str()).ok_or_else(|| {
            Error::config(
                "store_scoped_visual_media",
                "visual episode lacks its dependents root",
            )
        })?;
        let root: PerceptionSourceDependentsRootV1 =
            bm_core::compact_runtime::json::from_value((**root_value).clone())
                .map_err(|error| Error::config("store_scoped_visual_media", error.to_string()))?;
        root.validate_contract()?;
        let media_edges = root
            .edges
            .iter()
            .filter(|edge| edge.kind == PerceptionSourceDependentKindV1::MediaEvidence)
            .collect::<Vec<_>>();
        if root.source != episode.source_ref()?
            || media_edges.len() != usize::from(episode.media.is_some())
            || episode.media.as_ref().is_some_and(|media| {
                !media_edges.iter().any(|edge| {
                    edge.owner_key == media.key
                        && edge.content_digest == media.sha256
                        && edge.owner_revision.is_none()
                })
            })
        {
            return Err(Error::config(
                "store_scoped_visual_media",
                "media owner differs from its exact source root",
            ));
        }
        if let Some(media) = episode.media {
            if owners.insert(media.key.clone(), media).is_some() {
                return Err(Error::config(
                    "store_scoped_visual_media",
                    "duplicate media owner key in selected projection",
                ));
            }
        }
    }
    if roots.keys().any(|key| !episode_keys.contains(key)) {
        return Err(Error::config(
            "store_scoped_visual_media",
            "source root has no selected visual episode",
        ));
    }
    Ok(owners)
}
