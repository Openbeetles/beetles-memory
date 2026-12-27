//! Historical authorization projection, semantic archive projection/rebuild, and
//! `PerceptionDomainVerifier` implementing `DomainMaintenanceHook`.

use std::collections::BTreeMap;

use bm_core::memory::{
    CanonicalTurnCommitmentV1, LongTermMemoryVersionMaterial, PerceptionSourceDependentEdgeV1,
    PerceptionSourceDependentKindV1, PerceptionSourceDependentsRootV1, TranscriptTurnHeader,
};
use bm_core::Result;
use serde_json::Value;

use crate::runtime::recall_store::{
    LONG_TERM_HEAD_MANIFEST_NAMESPACE, LONG_TERM_VERSION_MATERIAL_NAMESPACE,
};
use crate::runtime::soul_store::keys::{
    SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE, SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE,
    SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE,
};
use crate::storage::backend::{DomainMaintenanceHook, StorageSnapshot};
use crate::storage::error::SqliteVerificationFinding;
use crate::storage::schema::{
    lookup_json_namespace, NamespaceOwnerDomain, CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
};
use crate::storage::types::StoreSnapshot;

use super::episode_contract::perception_episode_storage_key;
use super::graph_and_replay::{
    validate_perception_graph, verify_media_content, verify_media_owner,
};
use super::types::{
    PerceptionEpisodeEvidenceV1, PerceptionHistoricalAuthorizationV1,
    PerceptionSourceAuthorizationV1, PerceptionSourceEpisodeCountV1, PerceptionTurnTaintV1,
};
use super::{
    invalid, PERCEPTION_EPISODE_NAMESPACE, PERCEPTION_EPISODE_SCHEMA_VERSION,
    PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE, PERCEPTION_JSON_NAMESPACES,
    PERCEPTION_MEDIA_NAMESPACE, PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE,
    PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE, PERCEPTION_TURN_TAINT_NAMESPACE,
};

pub(crate) fn project_perception_historical_authorization(
    episode: &PerceptionEpisodeEvidenceV1,
    active: &PerceptionSourceAuthorizationV1,
) -> Result<PerceptionHistoricalAuthorizationV1> {
    episode.validate_contract()?;
    active.validate_contract()?;
    if active.memory_space_id != episode.memory_space_id
        || active.subject_id != episode.subject_id
        || active.relationship_id != episode.relationship_id
        || active.source != episode.source
        || active.source_kind != episode.source_kind
        || active.revoke_epoch != episode.revoke_epoch
        || active.authorization_generation != episode.authorization_generation
        || episode.retention_ceiling > active.retention_ceiling
        || !active.user_consent_attested
    {
        return Err(invalid(
            "active authorization cannot attest historical episode",
        ));
    }
    let historical = PerceptionHistoricalAuthorizationV1 {
        schema_version: PERCEPTION_EPISODE_SCHEMA_VERSION,
        source: episode.source_ref()?,
        source_kind: active.source_kind,
        authorization_generation: active.authorization_generation,
        retention_ceiling: active.retention_ceiling,
        user_consent_attested: active.user_consent_attested,
        policy_manifest_revision: active.policy_manifest_revision,
        policy_manifest_digest: active.policy_manifest_digest.clone(),
        authorized_at_unix_secs: active.updated_at_unix_secs,
    };
    historical.validate_episode(episode)?;
    Ok(historical)
}

/// A default archive carries visual semantics and provenance, never media bytes
/// or a live capture credential. Unrelated namespaces return `Ok(None)`.
pub(crate) fn project_perception_semantic_archive_doc(
    namespace: &str,
    key: &str,
    value: &Value,
) -> Result<Option<Value>> {
    let projected = match namespace {
        PERCEPTION_EPISODE_NAMESPACE => {
            let mut episode: PerceptionEpisodeEvidenceV1 =
                bm_core::compact_runtime::json::from_value_ref(value)
                    .map_err(|error| invalid(error.to_string()))?;
            episode.validate_contract()?;
            if episode.key()? != key {
                return Err(invalid("archive episode key mismatch"));
            }
            episode.media = None;
            bm_core::compact_runtime::json::to_value(episode)
                .map_err(|error| invalid(error.to_string()))?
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
            )? != key
            {
                return Err(invalid("archive source root key mismatch"));
            }
            let edges = root
                .edges
                .into_iter()
                .filter(|edge| edge.kind != PerceptionSourceDependentKindV1::MediaEvidence)
                .collect();
            let projected = PerceptionSourceDependentsRootV1::new(root.source, edges)?;
            bm_core::compact_runtime::json::to_value(projected)
                .map_err(|error| invalid(error.to_string()))?
        }
        PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE => {
            let historical: PerceptionHistoricalAuthorizationV1 =
                bm_core::compact_runtime::json::from_value_ref(value)
                    .map_err(|error| invalid(error.to_string()))?;
            historical.validate_contract()?;
            if historical.key()? != key {
                return Err(invalid("archive historical authorization key mismatch"));
            }
            value.clone()
        }
        PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE => {
            let count: PerceptionSourceEpisodeCountV1 =
                bm_core::compact_runtime::json::from_value_ref(value)
                    .map_err(|error| invalid(error.to_string()))?;
            count.validate_contract()?;
            if count.key()? != key {
                return Err(invalid("archive source count key mismatch"));
            }
            value.clone()
        }
        PERCEPTION_TURN_TAINT_NAMESPACE => {
            let taint: PerceptionTurnTaintV1 =
                bm_core::compact_runtime::json::from_value_ref(value)
                    .map_err(|error| invalid(error.to_string()))?;
            taint.validate_contract()?;
            if taint.key()? != key {
                return Err(invalid("archive turn taint key mismatch"));
            }
            value.clone()
        }
        _ => return Ok(None),
    };
    Ok(Some(projected))
}

fn is_protected_soul_namespace(namespace: &str) -> bool {
    matches!(
        lookup_json_namespace(namespace).map(|spec| spec.domain),
        Some(
            NamespaceOwnerDomain::SubjectGlobalSoul
                | NamespaceOwnerDomain::SubjectSoulGovernance
                | NamespaceOwnerDomain::RelationshipSourceGovernance
        )
    )
}

/// Rebuild visual reverse edges against final disclosed owners in a `StoreSnapshot`.
pub(crate) fn rebuild_perception_archive_roots(snapshot: &mut StoreSnapshot) -> Result<()> {
    let carries_soul_owner = snapshot
        .json
        .keys()
        .any(|ns| is_protected_soul_namespace(ns));
    let mut episodes = BTreeMap::new();
    let mut episode_refs = BTreeMap::new();
    if let Some(ep_map) = snapshot.json.get(PERCEPTION_EPISODE_NAMESPACE) {
        for (key, value) in ep_map {
            let episode: PerceptionEpisodeEvidenceV1 =
                bm_core::compact_runtime::json::from_value_ref(value)
                    .map_err(|error| invalid(error.to_string()))?;
            episode.validate_contract()?;
            if episode.key()? != *key {
                return Err(invalid("archive episode key mismatch"));
            }
            episode_refs.insert(key.clone(), episode.source_ref_validated()?);
            episodes.insert(key.clone(), episode);
        }
    }
    if let Some(turn_map) = snapshot.json.get(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE) {
        for value in turn_map.values() {
            let header: TranscriptTurnHeader =
                bm_core::compact_runtime::json::from_value_ref(value)
                    .map_err(|error| invalid(error.to_string()))?;
            if header.turn_phase.is_open() {
                continue;
            }
            for usage in &header.perception_source_uses {
                let source = &usage.source;
                let key = perception_episode_storage_key(
                    &source.memory_space_id,
                    &source.subject_id,
                    &source.source,
                    &source.episode_id,
                )?;
                if episode_refs.get(&key) != Some(source) {
                    return Err(invalid(
                        "archive Transcript retains a missing visual source",
                    ));
                }
            }
        }
    }
    if let Some(mat_map) = snapshot.json.get(LONG_TERM_VERSION_MATERIAL_NAMESPACE) {
        for value in mat_map.values() {
            let material: LongTermMemoryVersionMaterial =
                bm_core::compact_runtime::json::from_value_ref(value)
                    .map_err(|error| invalid(error.to_string()))?;
            for source in &material.governed_content.perception_sources {
                let key = perception_episode_storage_key(
                    &source.memory_space_id,
                    &source.subject_id,
                    &source.source,
                    &source.episode_id,
                )?;
                if episode_refs.get(&key) != Some(source) {
                    return Err(invalid(
                        "archive long-term owner retains a missing visual source",
                    ));
                }
            }
        }
    }
    let mut rebuilt = BTreeMap::new();
    let root_map = snapshot
        .json
        .get(PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE)
        .cloned()
        .unwrap_or_default();
    for (key, episode) in &episodes {
        let source = episode_refs
            .get(key)
            .cloned()
            .ok_or_else(|| invalid("archive episode lacks cached source ref"))?;
        let root_val = root_map
            .get(key)
            .ok_or_else(|| invalid("archive episode lacks source root"))?;
        let old: PerceptionSourceDependentsRootV1 =
            bm_core::compact_runtime::json::from_value_ref(root_val)
                .map_err(|error| invalid(error.to_string()))?;
        old.validate_contract()?;
        if old.source != source
            || old.edges.iter().any(|edge| match edge.kind {
                PerceptionSourceDependentKindV1::MediaEvidence
                | PerceptionSourceDependentKindV1::TranscriptTurn
                | PerceptionSourceDependentKindV1::LongTermOwnerRevision => false,
                PerceptionSourceDependentKindV1::SoulRoot
                | PerceptionSourceDependentKindV1::SoulRevision => carries_soul_owner,
                _ => true,
            })
        {
            return Err(invalid(
                "archive source root has unsupported or mismatched lineage",
            ));
        }
        let mut edges = Vec::new();
        if let Some(media) = &episode.media {
            edges.push(PerceptionSourceDependentEdgeV1 {
                kind: PerceptionSourceDependentKindV1::MediaEvidence,
                memory_space_id: source.memory_space_id.clone(),
                subject_id: source.subject_id.clone(),
                relationship_id: source.relationship_id.clone(),
                owner_key: media.key.clone(),
                owner_revision: None,
                content_digest: media.sha256.clone(),
            });
        }
        if let Some(turn_map) = snapshot.json.get(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE) {
            for (owner_key, value) in turn_map {
                let header: TranscriptTurnHeader =
                    bm_core::compact_runtime::json::from_value_ref(value)
                        .map_err(|error| invalid(error.to_string()))?;
                if header.turn_phase.is_open() {
                    continue;
                }
                if header
                    .perception_source_uses
                    .iter()
                    .any(|usage| usage.source == source)
                {
                    let content_digest = CanonicalTurnCommitmentV1::from_turn_header(&header)?
                        .perception_dependent_digest(header.lifecycle_state)?;
                    edges.push(PerceptionSourceDependentEdgeV1 {
                        kind: PerceptionSourceDependentKindV1::TranscriptTurn,
                        memory_space_id: source.memory_space_id.clone(),
                        subject_id: source.subject_id.clone(),
                        relationship_id: source.relationship_id.clone(),
                        owner_key: owner_key.clone(),
                        owner_revision: Some(header.turn_seq),
                        content_digest,
                    });
                }
            }
        }
        if let Some(mat_map) = snapshot.json.get(LONG_TERM_VERSION_MATERIAL_NAMESPACE) {
            for (owner_key, value) in mat_map {
                let material: LongTermMemoryVersionMaterial =
                    bm_core::compact_runtime::json::from_value_ref(value)
                        .map_err(|error| invalid(error.to_string()))?;
                if material
                    .governed_content
                    .perception_sources
                    .contains(&source)
                {
                    edges.push(PerceptionSourceDependentEdgeV1 {
                        kind: PerceptionSourceDependentKindV1::LongTermOwnerRevision,
                        memory_space_id: source.memory_space_id.clone(),
                        subject_id: source.subject_id.clone(),
                        relationship_id: source.relationship_id.clone(),
                        owner_key: owner_key.clone(),
                        owner_revision: Some(material.owner_revision),
                        content_digest: format!("sha256:{}", material.content_digest),
                    });
                }
            }
        }
        let root = PerceptionSourceDependentsRootV1::new(source, edges)?;
        rebuilt.insert(
            key.clone(),
            bm_core::compact_runtime::json::to_value(root)
                .map_err(|error| invalid(error.to_string()))?,
        );
    }
    if let Some(roots) = snapshot
        .json
        .get_mut(PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE)
    {
        for (key, value) in roots.iter_mut() {
            *value = rebuilt
                .remove(key)
                .ok_or_else(|| invalid("archive has orphan visual source root"))?;
        }
    }
    if !rebuilt.is_empty() {
        return Err(invalid(
            "archive failed to rebuild every visual source root",
        ));
    }
    Ok(())
}

/// Full import gate verifying every visual owner, reverse dependent edge, turn taint,
/// source counter, retention ban, and media blob inside a portable `StoreSnapshot`.
pub(crate) fn validate_perception_store_image(snapshot: &StoreSnapshot) -> Result<()> {
    let mut json = BTreeMap::<(String, String), Value>::new();
    for (namespace, entries) in &snapshot.json {
        for (key, value) in entries {
            json.insert((namespace.clone(), key.clone()), value.clone());
        }
    }
    let media_blobs = snapshot.blobs.get(PERCEPTION_MEDIA_NAMESPACE);
    validate_perception_graph(&json, |owner| {
        let bytes = media_blobs
            .and_then(|map| map.get(&owner.key))
            .map(Vec::as_slice);
        verify_media_content(owner, bytes)
    })?;
    if let Some(blobs) = media_blobs {
        let episodes = snapshot.json.get(PERCEPTION_EPISODE_NAMESPACE);
        for key in blobs.keys() {
            verify_media_owner(key, |ep_key| {
                Ok(episodes.and_then(|map| map.get(ep_key)).cloned())
            })?;
        }
    }
    Ok(())
}

/// Read-only verification hook plugged into `StorageBackend::verify_sqlite`.
/// Converts corrupt JSON, schema drift, missing reverse edges, and orphan media
/// blobs into structured `SqliteVerificationFinding` entries without aborting.
pub(crate) struct PerceptionDomainVerifier;

impl DomainMaintenanceHook for PerceptionDomainVerifier {
    fn verify_domain(
        &self,
        snapshot: &dyn StorageSnapshot,
    ) -> Result<Vec<SqliteVerificationFinding>> {
        let mut findings = Vec::new();
        let mut json = BTreeMap::<(String, String), Value>::new();
        for ns in PERCEPTION_JSON_NAMESPACES {
            for (k, v) in snapshot.list_json_prefix(ns, "")? {
                json.insert((ns.to_string(), k), v);
            }
        }
        for ns in [
            CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
            LONG_TERM_HEAD_MANIFEST_NAMESPACE,
            LONG_TERM_VERSION_MATERIAL_NAMESPACE,
            SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE,
            SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE,
            SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE,
        ] {
            for (k, v) in snapshot.list_json_prefix(ns, "")? {
                json.insert((ns.to_string(), k), v);
            }
        }
        let media_keys = snapshot.list_blob_keys_prefix(PERCEPTION_MEDIA_NAMESPACE, "")?;
        match validate_perception_graph(&json, |owner| {
            let bytes = snapshot.get_blob(PERCEPTION_MEDIA_NAMESPACE, &owner.key)?;
            verify_media_content(owner, bytes.as_deref())
        }) {
            Ok(()) => {}
            Err(e @ (bm_core::Error::Storage { .. } | bm_core::Error::Io { .. })) => return Err(e),
            Err(err) => findings.push(SqliteVerificationFinding {
                stage: err.stage(),
                namespace: Some(PERCEPTION_EPISODE_NAMESPACE.to_string()),
                row_id: None,
                derived_index: false,
            }),
        }
        for key in media_keys {
            match verify_media_owner(&key, |ep_key| {
                snapshot.get_json(PERCEPTION_EPISODE_NAMESPACE, ep_key)
            }) {
                Ok(()) => {}
                Err(e @ (bm_core::Error::Storage { .. } | bm_core::Error::Io { .. })) => {
                    return Err(e);
                }
                Err(err) => findings.push(SqliteVerificationFinding {
                    stage: err.stage(),
                    namespace: Some(PERCEPTION_MEDIA_NAMESPACE.to_string()),
                    row_id: None,
                    derived_index: false,
                }),
            }
        }
        Ok(findings)
    }
}
