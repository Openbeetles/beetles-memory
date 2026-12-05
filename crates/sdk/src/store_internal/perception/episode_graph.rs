//! Build and validate the exact reverse links for one visual episode.
use super::*;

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
        value: &serde_json::Value,
        state: &BackendTransactionState,
    ) -> Result<()> {
        let source = &self.source;
        if namespace == "conversation_transcript" {
            let record: TranscriptTurnRecord =
                bm_core::compact_runtime::json::from_value(value.clone())
                    .map_err(|error| invalid(error.to_string()))?;
            if record
                .perception_source_uses
                .iter()
                .any(|usage| &usage.source == source)
            {
                if record.key.memory_space_id != source.memory_space_id
                    || record.subject != source.subject_id
                {
                    return Err(invalid("snapshot visual Transcript crosses source scope"));
                }
                for usage in &record.perception_source_uses {
                    if &usage.source == source {
                        if let PerceptionReplyEvidenceV1::ReplayedOwner { owner } = &usage.delivery
                        {
                            validate_replayed_source_in_state(
                                state,
                                &usage.source,
                                owner,
                                record.mounted_relationship_id.as_deref(),
                            )?;
                        }
                    }
                }
                if let PerceptionSourceRef::UserAttachment { message_id, .. } =
                    &self.episode.origin_ref
                {
                    self.user_attachment_verified |= record.input_messages.iter().any(|message| {
                        message.message_id == *message_id
                            && message.role == "user"
                            && message.authority
                                == bm_core::memory::MemoryEvidenceAuthority::UserAsserted
                    });
                }
                self.edges.push(PerceptionSourceDependentEdgeV1 {
                    kind: PerceptionSourceDependentKindV1::TranscriptTurn,
                    memory_space_id: source.memory_space_id.clone(),
                    subject_id: source.subject_id.clone(),
                    relationship_id: source.relationship_id.clone(),
                    owner_key: owner_key.to_owned(),
                    owner_revision: Some(record.sequence),
                    content_digest: format!(
                        "sha256:{:x}",
                        Sha256::digest(
                            bm_core::compact_runtime::json::to_vec(&record)
                                .map_err(|error| invalid(error.to_string()))?
                        )
                    ),
                });
            }
        } else if namespace == crate::store_internal::LONG_TERM_VERSION_MATERIAL_NAMESPACE {
            let material: bm_core::memory::LongTermMemoryVersionMaterial =
                bm_core::compact_runtime::json::from_value(value.clone())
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
        if self.edges.len() > bm_core::memory::MAX_PERCEPTION_SOURCE_DEPENDENT_EDGES_V1 {
            return Err(invalid("visual source has too many actual dependents"));
        }
        Ok(())
    }
    pub(crate) fn finish(
        mut self,
        soul_authorities: &BackendTransactionState,
    ) -> Result<PerceptionSourceDependentsRootV1> {
        if !self.user_attachment_verified {
            return Err(invalid(
                "snapshot user-shared visual lacks exact user message",
            ));
        }
        self.edges.extend(live_soul_edges_for_source(
            &soul_authorities.json,
            &self.source,
        )?);
        PerceptionSourceDependentsRootV1::new(self.source, self.edges)
    }
}
