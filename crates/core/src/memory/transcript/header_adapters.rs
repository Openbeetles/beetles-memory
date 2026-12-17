//! Store v33 `TranscriptTurnHeader` validation and availability adapters
//! extracted from `transcript.rs` to keep every source file under 2,500 lines.

use std::collections::BTreeSet;

#[allow(unused_imports)]
use crate::compact_runtime::CompactBTreeExt;
use crate::error::{Error, Result};

use super::super::PrivateFactScope;
use super::{
    canonical_sha256_digest, PerceptionReplyEvidenceV1, TranscriptAttrEnvelope,
    TranscriptAttrScope, TranscriptEvidenceRef, TranscriptExternalContentManifestV1,
    TranscriptExternalContentUseV1, TranscriptLifecycleState, TranscriptRedactionState,
    TranscriptTurnHeader,
};

impl TranscriptAttrEnvelope {
    pub fn validate_for_header(&self, header: &TranscriptTurnHeader) -> Result<()> {
        self.validate()?;
        if header.lifecycle_state == TranscriptLifecycleState::RawDeleted {
            return Err(Error::config(
                "transcript_attr",
                "raw-deleted transcript cannot receive attrs",
            ));
        }
        if self.target.key != header.key {
            return Err(Error::config(
                "transcript_attr",
                "attr target key does not match transcript turn key",
            ));
        }
        if self.target.turn_id != header.turn_id {
            return Err(Error::config(
                "transcript_attr",
                "attr target turn_id does not match transcript turn",
            ));
        }
        if let TranscriptAttrScope::Message = self.target.scope {
            let message_id = self.target.message_id.as_deref().unwrap_or_default();
            let has_message = header
                .settled_summary
                .as_ref()
                .is_some_and(|s| s.message_refs.iter().any(|m| m.message_id == message_id));
            if !has_message {
                return Err(Error::config(
                    "transcript_attr",
                    "attr target message_id does not exist in transcript turn",
                ));
            }
        }
        Ok(())
    }
}

impl TranscriptEvidenceRef {
    pub fn is_available_for_fact_header(
        &self,
        header: &TranscriptTurnHeader,
        scope: Option<&PrivateFactScope>,
    ) -> bool {
        scope.is_none_or(|scope| {
            self.canonical_turn_digest.is_some() && scope.permits_turn_header(header)
        }) && self.is_available_in_header(header)
    }

    pub fn is_available_in_header(&self, header: &TranscriptTurnHeader) -> bool {
        !header.turn_phase.is_open()
            && self.canonical_turn_digest.as_ref().is_none_or(|digest| {
                canonical_sha256_digest(digest)
                    && header.canonical_turn_digest.as_deref() == Some(digest.as_str())
            })
            && self.memory_space_id == header.key.memory_space_id
            && self.channel_id == header.key.channel_id
            && self.conversation_id == header.key.conversation_id
            && self.turn_id == header.turn_id
            && self.subject_id.as_deref() == Some(header.mounted_subject_id.as_str())
            && header.redaction_state == TranscriptRedactionState::RawAvailable
            && matches!(
                header.lifecycle_state,
                TranscriptLifecycleState::Active | TranscriptLifecycleState::Archived
            )
            && match self.message_id.as_deref() {
                Some(id) => header.settled_summary.as_ref().is_some_and(|summary| {
                    summary.message_refs.iter().any(|msg| {
                        !msg.raw_deleted
                            && msg.message_id == id
                            && self.authority == Some(msg.authority)
                    })
                }),
                None => self.authority.is_none(),
            }
    }
}

impl TranscriptExternalContentManifestV1 {
    pub fn validate_against_header(&self, header: &TranscriptTurnHeader) -> Result<()> {
        let valid_id = |value: &str| {
            !value.is_empty()
                && value.len() <= 256
                && value.trim() == value
                && !value.chars().any(char::is_control)
        };
        if self.request_sha256.is_empty()
            || self.request_sha256.len() > 64
            || self.uses.len() > 128
            || self
                .request_sha256
                .iter()
                .any(|digest| !canonical_sha256_digest(digest))
            || self
                .request_sha256
                .windows(2)
                .any(|pair| pair[0] >= pair[1])
            || self.uses.windows(2).any(|pair| pair[0] >= pair[1])
            || (header.external_content_used == self.uses.is_empty())
        {
            return Err(Error::config(
                "transcript_external_content",
                "host inventory is not canonical or complete",
            ));
        }
        let requests = self.request_sha256.iter().collect_btree_set();
        let mut covered_tool_observations = BTreeSet::new();
        for usage in &self.uses {
            let (request_sha256, tool_observation_id) = match usage {
                TranscriptExternalContentUseV1::Visual {
                    source,
                    input_id,
                    packet_id,
                    request_sha256,
                    receipt_digest,
                    tool_observation_id,
                } => {
                    source.validate_contract()?;
                    if source.memory_space_id != header.key.memory_space_id
                        || source.subject_id != header.mounted_subject_id
                        || !valid_id(input_id)
                        || !valid_id(packet_id)
                        || !canonical_sha256_digest(receipt_digest)
                        || !header.perception_source_uses.iter().any(|source_use| {
                            source_use.source == *source
                                && matches!(
                                    &source_use.delivery,
                                    PerceptionReplyEvidenceV1::HostAttested { receipt_digest: proof }
                                        if proof == receipt_digest
                                )
                        })
                    {
                        return Err(Error::config(
                            "transcript_external_content",
                            "visual inventory lacks its exact admitted source and receipt",
                        ));
                    }
                    (request_sha256, tool_observation_id.as_deref())
                }
                TranscriptExternalContentUseV1::ReplayedVisual {
                    source,
                    owner,
                    request_sha256,
                } => {
                    source.validate_contract()?;
                    if source.memory_space_id != header.key.memory_space_id
                        || source.subject_id != header.mounted_subject_id
                        || !header.perception_source_uses.iter().any(|source_use| {
                            source_use.source == *source
                                && matches!(
                                    &source_use.delivery,
                                    PerceptionReplyEvidenceV1::ReplayedOwner { owner: proof }
                                        if proof == owner
                                )
                        })
                    {
                        return Err(Error::config(
                            "transcript_external_content",
                            "replayed visual inventory lacks its exact admitted owner",
                        ));
                    }
                    (request_sha256, None)
                }
                TranscriptExternalContentUseV1::Other {
                    content_digest,
                    request_sha256,
                    tool_observation_id,
                    ..
                } => {
                    if !canonical_sha256_digest(content_digest) {
                        return Err(Error::config(
                            "transcript_external_content",
                            "other external content digest is invalid",
                        ));
                    }
                    (request_sha256, tool_observation_id.as_deref())
                }
            };
            if !requests.contains(request_sha256)
                || tool_observation_id.is_some_and(|id| !valid_id(id))
            {
                return Err(Error::config(
                    "transcript_external_content",
                    "external item is outside the attested request set",
                ));
            }
            if let Some(id) = tool_observation_id {
                if !covered_tool_observations.insert(id) {
                    return Err(Error::config(
                        "transcript_external_content",
                        "tool observation is counted more than once",
                    ));
                }
            }
        }
        let actual_tools = header
            .settled_summary
            .as_ref()
            .map(|summary| summary.tool_observations.as_slice())
            .unwrap_or(&[])
            .iter()
            .map(|observation| observation.observation_id.as_str())
            .collect_btree_set();
        if covered_tool_observations != actual_tools {
            return Err(Error::config(
                "transcript_external_content",
                "tool observations are not exactly covered by the external inventory",
            ));
        }
        Ok(())
    }

    pub fn visual_only_for_header(&self, header: &TranscriptTurnHeader) -> bool {
        self.validate_against_header(header).is_ok()
            && !self.uses.is_empty()
            && self.uses.iter().all(|usage| {
                matches!(
                    usage,
                    TranscriptExternalContentUseV1::Visual { .. }
                        | TranscriptExternalContentUseV1::ReplayedVisual { .. }
                )
            })
            && header.perception_source_uses.len() == self.uses.len()
    }
}
