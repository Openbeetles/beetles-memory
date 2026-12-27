//! Fail-closed closure verification helpers for Subject Soul snapshot reads.

use std::collections::{BTreeMap, BTreeSet};

use bm_core::memory::{
    perception_episode_semantic_digest, GovernedTurnPersonaEvidenceV1, PerceptionEpisodeSourceRef,
    PerceptionModality, PerceptionRetentionCeiling, PerceptionSourceKey, PerceptionSourceKind,
    PerceptionSourceRef, PerceptionTime, SubjectAttribution, SubjectSoulGenerationTombstoneV1,
    SubjectSoulLifecycleHeadV1, SubjectSoulLifecycleStateV1, SubjectSoulOwnedDocumentV1,
    SubjectSoulRelationshipProjectionV1, SubjectSoulRevisionMaterialV1,
    SubjectSoulScopeManifestEntryV1, SubjectSoulScopeManifestV1, SubjectSoulSourceRefV1,
    TranscriptTurnHeader, VisualEvidenceOrigin, VisualObservation, VisualSensitivity,
};
use bm_core::{Error, Result};
use serde::Deserialize;
use serde_json::Value;

use crate::runtime::soul_store::keys::{
    perception_episode_storage_key, subject_soul_generation_tombstone_key,
    subject_soul_relationship_projection_key, subject_soul_revision_material_key,
    subject_soul_source_address, validate_soul_layer_doc, MAX_EPISODE_ID_LEN,
    SUBJECT_SOUL_GENERATION_TOMBSTONE_NAMESPACE, SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE,
    SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE, TURN_PERSONA_EVIDENCE_NAMESPACE,
};
use crate::runtime::soul_store::read::{decode_value, project_turn_from_json_map};
use crate::runtime::soul_store::withdrawal::validate_evidence_source;
use crate::runtime::soul_store::SubjectSoulStoreFailure;
use crate::storage::schema::is_subject_global_soul_namespace;

const PERCEPTION_EPISODE_SCHEMA_VERSION: u32 = 1;
const MAX_OBSERVATION_CHARS: usize = 4096;
const MAX_DURABLE_MEDIA_BYTES: usize = 8 * 1024 * 1024;

fn is_prefixed_sha256(value: &str) -> bool {
    value.len() == 71
        && value.starts_with("sha256:")
        && value[7..].bytes().all(|b| b.is_ascii_hexdigit())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PerceptionMediaOwnerRefV1 {
    key: String,
    sha256: String,
    mime: String,
    byte_len: usize,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PerceptionDeliveryEvidenceV1 {
    input_id: String,
    packet_id: String,
    turn_id: String,
    final_request_sha256: String,
    sent_media_sha256: String,
    receipt_sha256: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PerceptionEpisodeIdentityHeader {
    schema_version: u32,
    memory_space_id: String,
    subject_id: String,
    relationship_id: Option<String>,
    source: PerceptionSourceKey,
    revoke_epoch: u64,
    authorization_generation: u64,
    episode_id: String,
    input_id: String,
    modality: PerceptionModality,
    source_kind: PerceptionSourceKind,
    origin_ref: PerceptionSourceRef,
    time: PerceptionTime,
    retention_ceiling: PerceptionRetentionCeiling,
    audio_free_video_sha256: Option<String>,
    observation: Option<VisualObservation>,
    delivery: Option<PerceptionDeliveryEvidenceV1>,
    media: Option<PerceptionMediaOwnerRefV1>,
}

/// Decodes a persisted perception episode JSON document and verifies full durable contract,
/// privacy/safety gates, delivery/media bindings, and semantic digest.
pub(crate) fn decode_episode_source_identity(
    value: &Value,
) -> Result<(PerceptionEpisodeSourceRef, String, String)> {
    let invalid = |msg: &str| Error::config("perception_source_verify", msg);
    let ep: PerceptionEpisodeIdentityHeader =
        decode_value(value).map_err(|_| invalid("invalid perception source episode"))?;
    if ep.schema_version != PERCEPTION_EPISODE_SCHEMA_VERSION
        || ep.authorization_generation == 0
        || ep.modality != PerceptionModality::Visual
        || !matches!(
            ep.source_kind,
            PerceptionSourceKind::HostVisualObservation
                | PerceptionSourceKind::HumanUserSharedMedia
        )
        || (ep.source_kind == PerceptionSourceKind::HostVisualObservation
            && ep.source.device_id.is_none())
        || ep.retention_ceiling < PerceptionRetentionCeiling::DurableSemantic
        || (ep.observation.is_none() && ep.delivery.is_none())
        || ep.time.presented_at_unix_ms == 0
        || ep
            .time
            .observed_at_unix_ms
            .is_some_and(|at| at > ep.time.presented_at_unix_ms)
        || ep.relationship_id.as_deref().is_some_and(str::is_empty)
    {
        return Err(invalid("perception episode violates durable contract"));
    }
    if let Some(digest) = &ep.audio_free_video_sha256 {
        if !is_prefixed_sha256(digest) {
            return Err(invalid("invalid audio_free_video_sha256"));
        }
    }
    for field in [
        ep.memory_space_id.as_str(),
        ep.subject_id.as_str(),
        ep.episode_id.as_str(),
        ep.input_id.as_str(),
    ] {
        if field.is_empty() || field.len() > MAX_EPISODE_ID_LEN {
            return Err(invalid("perception episode identity field invalid"));
        }
    }
    ep.source
        .validate_contract()
        .map_err(|_| invalid("invalid perception source key"))?;
    bm_core::memory::PerceptionSource {
        key: ep.source.clone(),
        kind: ep.source_kind,
        source_ref: ep.origin_ref,
    }
    .validate_contract()
    .map_err(|_| invalid("invalid perception origin source"))?;
    if let Some(delivery) = &ep.delivery {
        if delivery.input_id.trim().is_empty()
            || delivery.input_id.len() > MAX_EPISODE_ID_LEN
            || delivery.packet_id.trim().is_empty()
            || delivery.packet_id.len() > MAX_EPISODE_ID_LEN
            || delivery.turn_id.trim().is_empty()
            || delivery.turn_id.len() > MAX_EPISODE_ID_LEN
            || !is_prefixed_sha256(&delivery.final_request_sha256)
            || !is_prefixed_sha256(&delivery.sent_media_sha256)
            || !is_prefixed_sha256(&delivery.receipt_sha256)
            || delivery.input_id != ep.input_id
        {
            return Err(invalid("invalid perception delivery evidence"));
        }
    }
    if let Some(obs) = &ep.observation {
        obs.validate_contract()
            .map_err(|_| invalid("invalid visual observation contract"))?;
        if obs.scope.memory_space_id != ep.memory_space_id
            || obs.scope.subject_id != ep.subject_id
            || obs.scope.relationship_id != ep.relationship_id
            || obs.source_key != ep.source
            || obs.revoke_epoch != ep.revoke_epoch
            || obs.observed_at_unix_ms != ep.time.observed_at_unix_ms
            || obs.input_id != ep.input_id
            || obs.text.chars().count() > MAX_OBSERVATION_CHARS
        {
            return Err(invalid("observation differs from exact episode owner"));
        }
        if let VisualEvidenceOrigin::HostAttestedReply {
            delivery_receipt_digest,
            ..
        } = &obs.evidence_origin
        {
            if ep
                .delivery
                .as_ref()
                .is_none_or(|d| d.receipt_sha256 != *delivery_receipt_digest)
            {
                return Err(invalid("reply observation lacks matching delivery proof"));
            }
        }
        if obs.classification.sensitivity != VisualSensitivity::Ordinary
            || obs.classification.minor_present
            || obs.classification.sensitive_document_present
            || obs.classification.conflicting_evidence
            || !(matches!(
                obs.classification.subject_attribution,
                SubjectAttribution::VerifiedCurrentUser | SubjectAttribution::ContextualCurrentUser
            ) || (ep.source_kind == PerceptionSourceKind::HumanUserSharedMedia
                && obs.classification.ordinary_nonhuman_semantic_allowed()))
        {
            return Err(invalid("sensitive or unbound observation cannot persist"));
        }
    }
    if let Some(media) = &ep.media {
        let ep_key = perception_episode_storage_key(
            &ep.memory_space_id,
            &ep.subject_id,
            &ep.source,
            &ep.episode_id,
        )?;
        let expected_media_key = format!("media:{ep_key}");
        if ep.retention_ceiling != PerceptionRetentionCeiling::DurableMedia
            || ep.observation.as_ref().is_none_or(|obs| {
                !obs.classification
                    .media_evidence_allowed_for_source(ep.source_kind)
            })
            || media.key != expected_media_key
            || media.byte_len == 0
            || media.byte_len > MAX_DURABLE_MEDIA_BYTES
            || !is_prefixed_sha256(&media.sha256)
            || media.mime.trim().is_empty()
            || media.mime.len() > MAX_EPISODE_ID_LEN
            || (media.mime.starts_with("video/")
                && ep.audio_free_video_sha256.as_deref() != Some(media.sha256.as_str()))
        {
            return Err(invalid("media owner exceeds retention or privacy gate"));
        }
    }
    let content_digest = perception_episode_semantic_digest(value)
        .map_err(|_| invalid("cannot compute perception episode digest"))?;
    let source_ref = PerceptionEpisodeSourceRef {
        memory_space_id: ep.memory_space_id.clone(),
        subject_id: ep.subject_id.clone(),
        relationship_id: ep.relationship_id,
        source: ep.source,
        revoke_epoch: ep.revoke_epoch,
        episode_id: ep.episode_id,
        content_digest,
    };
    Ok((source_ref, ep.memory_space_id, ep.subject_id))
}

/// Validates a single manifest entry against its on-disk JSON document, canonical key,
/// owner, generation, revision, source lineage, and digest.
pub(crate) fn verify_manifest_entry(
    entry: &SubjectSoulScopeManifestEntryV1,
    val: &Value,
    head: &SubjectSoulLifecycleHeadV1,
    manifest: &SubjectSoulScopeManifestV1,
    required_rel_ids: &mut BTreeSet<String>,
    persona_turn_keys: &mut Vec<String>,
) -> std::result::Result<(), SubjectSoulStoreFailure> {
    if entry.namespace == SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE {
        let mat: SubjectSoulRevisionMaterialV1 =
            decode_value(val).map_err(|e| SubjectSoulStoreFailure::repair(e.to_string()))?;
        mat.validate_contract()
            .map_err(SubjectSoulStoreFailure::contract)?;
        let expected_key = subject_soul_revision_material_key(
            &head.memory_space_id,
            &head.subject_id,
            &head.soul_id,
            mat.generation,
            mat.revision,
        )
        .map_err(SubjectSoulStoreFailure::from_store)?;
        if mat.content_digest != entry.content_digest
            || expected_key != entry.physical_key
            || mat.memory_space_id != head.memory_space_id
            || mat.subject_id != head.subject_id
            || mat.soul_id != head.soul_id
            || mat.generation != head.generation
            || Some(mat.revision) != entry.revision
            || mat.source_lineage != entry.source_lineage
        {
            return Err(SubjectSoulStoreFailure::repair(
                "manifest revision material key/generation/revision/lineage/digest mismatch",
            ));
        }
    } else if entry.namespace == SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE {
        if head.state != SubjectSoulLifecycleStateV1::Active {
            return Err(SubjectSoulStoreFailure::repair(
                "relationship projection entry is only valid on Active Soul",
            ));
        }
        let proj: SubjectSoulRelationshipProjectionV1 =
            decode_value(val).map_err(|e| SubjectSoulStoreFailure::repair(e.to_string()))?;
        let expected_key = subject_soul_relationship_projection_key(
            &proj.memory_space_id,
            &proj.subject_id,
            &proj.soul_id,
            &proj.relationship_id,
            proj.generation,
        )
        .map_err(SubjectSoulStoreFailure::from_store)?;
        if proj.content_digest != entry.content_digest
            || expected_key != entry.physical_key
            || proj.memory_space_id != head.memory_space_id
            || proj.subject_id != head.subject_id
            || proj.soul_id != head.soul_id
            || proj.generation != head.generation
        {
            return Err(SubjectSoulStoreFailure::repair(
                "manifest relationship projection key/generation/digest/owner mismatch",
            ));
        }
        required_rel_ids.insert(proj.relationship_id);
    } else if entry.namespace == SUBJECT_SOUL_GENERATION_TOMBSTONE_NAMESPACE {
        let tomb: SubjectSoulGenerationTombstoneV1 = decode_value(val)
            .map_err(|e| SubjectSoulStoreFailure::repair(format!("invalid tombstone: {e}")))?;
        tomb.validate_contract()
            .map_err(SubjectSoulStoreFailure::contract)?;
        let expected_key = subject_soul_generation_tombstone_key(
            &tomb.memory_space_id,
            &tomb.subject_id,
            &tomb.soul_id,
            tomb.generation,
        )
        .map_err(SubjectSoulStoreFailure::from_store)?;
        if tomb.tombstone_digest != entry.content_digest
            || expected_key != entry.physical_key
            || tomb.memory_space_id != head.memory_space_id
            || tomb.subject_id != head.subject_id
            || tomb.soul_id != head.soul_id
        {
            return Err(SubjectSoulStoreFailure::repair(
                "manifest generation tombstone key/digest/owner mismatch",
            ));
        }
    } else {
        if !is_subject_global_soul_namespace(&entry.namespace) {
            return Err(SubjectSoulStoreFailure::repair(format!(
                "manifest entry targets non-Soul namespace {}",
                entry.namespace
            )));
        }
        let owned: SubjectSoulOwnedDocumentV1 = decode_value(val).map_err(|e| {
            SubjectSoulStoreFailure::repair(format!(
                "invalid Soul owned document in {}: {e}",
                entry.namespace
            ))
        })?;
        owned
            .validate_contract()
            .map_err(SubjectSoulStoreFailure::contract)?;
        if owned.content_digest != entry.content_digest
            || owned.namespace != entry.namespace
            || owned.physical_key != entry.physical_key
            || owned.memory_space_id != head.memory_space_id
            || owned.subject_id != head.subject_id
            || owned.soul_id != head.soul_id
            || owned.generation != head.generation
            || owned.revision != entry.revision
            || owned.source_lineage != entry.source_lineage
        {
            return Err(SubjectSoulStoreFailure::repair(
                "manifest owned document key/generation/revision/lineage/digest mismatch",
            ));
        }
        validate_soul_layer_doc(&owned)
            .map_err(|e| SubjectSoulStoreFailure::repair(e.to_string()))?;
        if entry.namespace == TURN_PERSONA_EVIDENCE_NAMESPACE {
            for src in &entry.source_lineage {
                if let SubjectSoulSourceRefV1::Transcript(_) = src {
                    if !manifest.source_review.withdrawn_sources.contains(src) {
                        let (_, k) = subject_soul_source_address(src)
                            .map_err(SubjectSoulStoreFailure::from_store)?;
                        persona_turn_keys.push(k);
                    }
                }
            }
        }
    }
    Ok(())
}

/// Ensures every visual Perception source in a live lineage is bound to a live Transcript
/// turn whose `perception_source_uses` cites that exact episode.
pub(crate) fn validate_perception_soul_transcript_binding(
    closure_map: &BTreeMap<(String, String), Value>,
    lineage: &[SubjectSoulSourceRefV1],
) -> std::result::Result<(), SubjectSoulStoreFailure> {
    let visual: Vec<_> = lineage
        .iter()
        .filter_map(|src| match src {
            SubjectSoulSourceRefV1::Perception(p) => Some(p),
            _ => None,
        })
        .collect();
    if visual.is_empty() {
        return Ok(());
    }
    let mut transcripts = Vec::new();
    for src in lineage
        .iter()
        .filter(|s| matches!(s, SubjectSoulSourceRefV1::Transcript(_)))
    {
        let addr = subject_soul_source_address(src).map_err(SubjectSoulStoreFailure::from_store)?;
        let raw = closure_map.get(&addr).ok_or_else(|| {
            SubjectSoulStoreFailure::repair("visual Soul source lacks Transcript owner")
        })?;
        let header: TranscriptTurnHeader = decode_value(raw)
            .map_err(|e| SubjectSoulStoreFailure::repair(format!("invalid turn header: {e}")))?;
        if !src.matches_turn_header(&header) {
            return Err(SubjectSoulStoreFailure::repair(
                "visual Soul Transcript source is withdrawn",
            ));
        }
        transcripts.push(header);
    }
    if visual.iter().any(|source| {
        !transcripts.iter().any(|header| {
            header
                .perception_source_uses
                .iter()
                .any(|use_ref| &use_ref.source == *source)
        })
    }) {
        return Err(SubjectSoulStoreFailure::repair(
            "visual Soul lineage lacks exact Transcript-bound episode",
        ));
    }
    Ok(())
}

/// Fail-closed validation of a single live source (Transcript, Perception, or Evidence)
/// referenced by a manifest entry or non-denied retained revision.
pub(crate) fn verify_live_source(
    val: &Value,
    manifest: &SubjectSoulScopeManifestV1,
    source: &SubjectSoulSourceRefV1,
    require_admission: bool,
) -> std::result::Result<(), SubjectSoulStoreFailure> {
    match source {
        SubjectSoulSourceRefV1::Transcript(_) => {
            let header: TranscriptTurnHeader = decode_value(val).map_err(|e| {
                SubjectSoulStoreFailure::repair(format!("invalid Transcript source header: {e}"))
            })?;
            if !source.matches_turn_header(&header) {
                return Err(SubjectSoulStoreFailure::repair(
                    "withdrawn or corrected Transcript remains in Soul closure",
                ));
            }
            if require_admission {
                let admission = header
                    .learning_evidence
                    .as_deref()
                    .and_then(|e| e.selection_receipt.as_ref())
                    .and_then(|r| r.soul_source_admission.as_ref())
                    .ok_or_else(|| {
                        SubjectSoulStoreFailure::repair("source lacks signed Soul admission")
                    })?;
                let adm_gen = admission
                    .generation()
                    .map_err(|e| SubjectSoulStoreFailure::repair(e.to_string()))?;
                if admission.owner.memory_space_id != manifest.memory_space_id
                    || admission.owner.subject_id != manifest.subject_id
                    || admission.owner.soul_id != manifest.soul_id
                    || adm_gen != manifest.generation
                {
                    return Err(SubjectSoulStoreFailure::repair(
                        "source admission differs from retained Soul generation",
                    ));
                }
            }
            Ok(())
        }
        SubjectSoulSourceRefV1::Perception(expected) => {
            let (source_ref, ep_space, ep_subject) = decode_episode_source_identity(val)
                .map_err(|e| SubjectSoulStoreFailure::repair(e.to_string()))?;
            if source_ref != *expected
                || ep_space != manifest.memory_space_id
                || ep_subject != manifest.subject_id
            {
                return Err(SubjectSoulStoreFailure::repair(
                    "Perception episode differs from exact Soul source",
                ));
            }
            Ok(())
        }
        SubjectSoulSourceRefV1::Evidence(expected) => validate_evidence_source(val, expected)
            .map_err(|e| SubjectSoulStoreFailure::repair(e.to_string())),
    }
}

/// Fail-closed canonical verification of a `soul_turn_persona_evidence` document against its
/// settled transcript turn header, items, and signed `soul_source_admission`.
pub(crate) fn verify_turn_persona_evidence(
    closure_map: &BTreeMap<(String, String), Value>,
    val: &Value,
) -> std::result::Result<(), SubjectSoulStoreFailure> {
    let document: SubjectSoulOwnedDocumentV1 = decode_value(val)
        .map_err(|e| SubjectSoulStoreFailure::repair(format!("invalid persona doc: {e}")))?;
    let evidence: GovernedTurnPersonaEvidenceV1 = decode_value(&document.body)
        .map_err(|e| SubjectSoulStoreFailure::repair(format!("invalid persona evidence: {e}")))?;
    let source = document
        .source_lineage
        .iter()
        .find(|s| s.transcript().is_some())
        .ok_or_else(|| {
            SubjectSoulStoreFailure::repair("persona evidence requires a Transcript source")
        })?;
    let addr = subject_soul_source_address(source).map_err(SubjectSoulStoreFailure::from_store)?;
    let raw_header = closure_map.get(&addr).ok_or_else(|| {
        SubjectSoulStoreFailure::repair("persona evidence Transcript source is missing")
    })?;
    let header: TranscriptTurnHeader = decode_value(raw_header).map_err(|e| {
        SubjectSoulStoreFailure::repair(format!("invalid persona turn header: {e}"))
    })?;
    let expected_closure = SubjectSoulSourceRefV1::closure_from_turn_header(&header)
        .map_err(|e| SubjectSoulStoreFailure::repair(e.to_string()))?;
    if document.source_lineage != expected_closure {
        return Err(SubjectSoulStoreFailure::repair(
            "persona evidence lacks exact visual and Transcript causal closure",
        ));
    }
    let admission = header
        .learning_evidence
        .as_deref()
        .and_then(|v| v.selection_receipt.as_ref())
        .and_then(|v| v.soul_source_admission.as_ref())
        .ok_or_else(|| {
            SubjectSoulStoreFailure::repair("persona evidence lacks signed source admission")
        })?;
    let record = project_turn_from_json_map(closure_map, &header)
        .map_err(|e| SubjectSoulStoreFailure::repair(e.to_string()))?;
    evidence.validate_source(admission, &record).map_err(|_| {
        SubjectSoulStoreFailure::repair("persona interpretation differs from canonical evidence")
    })?;
    if evidence.owner.memory_space_id != document.memory_space_id
        || evidence.owner.subject_id != document.subject_id
        || evidence.owner.soul_id != document.soul_id
        || evidence.generation != document.generation
        || !source.matches_turn_header(&header)
    {
        return Err(SubjectSoulStoreFailure::repair(
            "persona evidence owner or source differs",
        ));
    }
    Ok(())
}
