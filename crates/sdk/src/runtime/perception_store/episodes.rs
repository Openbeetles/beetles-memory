//! Perception episode intake planning, atomic persistence, listing, and media owner lookups.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use bm_core::compact_runtime::CompactSortExt;
use bm_core::memory::{
    CanonicalTurnCommitmentV1, MemoryEvidenceAuthority, PerceptionEpisodeSourceRef,
    PerceptionReplyEvidenceV1, PerceptionRetentionCeiling, PerceptionSourceDependentEdgeV1,
    PerceptionSourceDependentKindV1, PerceptionSourceDependentsRootV1, PerceptionSourceKind,
    PerceptionSourceRef, TranscriptTurnHeader, TranscriptTurnRecord, VisualEvidenceOrigin,
    VisualObservation,
};
use bm_core::{Error, Result};
use serde_json::Value;

use crate::storage::backend::StorageSnapshot;
use crate::storage::types::{
    MemoryStoreEventKind, Mutation, Precondition, StoreEventScope, WriteBatch, WriteCommitReport,
};
use crate::VisualMemoryEntry;

use super::authorization::{
    assert_episode_replay_allowed_in_snapshot, plan_source_episode_count_delta_in_snapshot,
};
use super::episode_contract::{perception_episode_owner_prefix, perception_episode_storage_key};
use super::fences::admit_new_episode_in_snapshot;
use super::replay_verify::validate_replay_owner_in_snapshot;
use super::types::{PerceptionEpisodeEvidenceV1, PerceptionTurnEpisodeIntakeV1};
use super::{
    invalid, make_event, merge_preconditions, parse_sha256_prefixed, sha256_prefixed,
    PerceptionStore, PERCEPTION_EPISODE_NAMESPACE, PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE,
    PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE, PERCEPTION_MEDIA_NAMESPACE,
    PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE,
};

/// Exact storage effects for withdrawing one episode. Callers may compose these
/// with Transcript, long-term, and Soul withdrawal before a single commit.
pub(crate) struct PerceptionEpisodeDeletionPlan {
    pub(crate) dependents: PerceptionSourceDependentsRootV1,
    pub(crate) mutations: Vec<Mutation>,
    pub(crate) preconditions: Vec<Precondition>,
}

fn transcript_edge_for_episode(
    record: &TranscriptTurnRecord,
    source: &PerceptionEpisodeSourceRef,
) -> Result<PerceptionSourceDependentEdgeV1> {
    let owner_key =
        TranscriptTurnHeader::storage_key_for(&record.key, &record.subject, &record.turn_id);
    let content_digest = CanonicalTurnCommitmentV1::from_turn_record(record)?
        .perception_dependent_digest(record.lifecycle_state)?;
    Ok(PerceptionSourceDependentEdgeV1 {
        kind: PerceptionSourceDependentKindV1::TranscriptTurn,
        memory_space_id: source.memory_space_id.clone(),
        subject_id: source.subject_id.clone(),
        relationship_id: source.relationship_id.clone(),
        owner_key,
        owner_revision: Some(record.sequence),
        content_digest,
    })
}

pub(crate) fn plan_perception_episode_intake_in_snapshot(
    snap: &dyn StorageSnapshot,
    record: &TranscriptTurnRecord,
    episodes: &[PerceptionTurnEpisodeIntakeV1],
    max_entries: usize,
) -> Result<(Vec<Mutation>, Vec<Precondition>)> {
    let fresh_uses = record
        .perception_source_uses
        .iter()
        .filter(|usage| {
            !matches!(
                &usage.delivery,
                PerceptionReplyEvidenceV1::ReplayedOwner { .. }
            )
        })
        .count();
    if episodes.len() != fresh_uses {
        return Err(invalid(
            "Transcript fresh visual sources and episode count differ",
        ));
    }
    let mut mutations = Vec::new();
    let mut preconditions = Vec::new();
    let mut seen = BTreeSet::new();
    for intake in episodes {
        let episode = &intake.episode;
        episode.validate_contract()?;
        if episode.memory_space_id != record.key.memory_space_id
            || episode.subject_id != record.subject
        {
            return Err(invalid("turn intake episode escapes canonical owner scope"));
        }
        if let PerceptionSourceRef::UserAttachment { message_id, .. } = &episode.origin_ref {
            if !record.input_messages.iter().any(|message| {
                message.message_id == *message_id
                    && message.role == "user"
                    && message.authority == MemoryEvidenceAuthority::UserAsserted
            }) {
                return Err(invalid("user-shared visual lacks exact user message owner"));
            }
        }
        if episode
            .delivery
            .as_ref()
            .is_some_and(|delivery| delivery.turn_id != record.turn_id)
            || episode.observation.as_ref().is_some_and(|observation| {
                observation.scope.turn_id.as_deref() != Some(record.turn_id.as_str())
                    || !matches!(
                        observation.evidence_origin,
                        VisualEvidenceOrigin::BeetleInference { .. }
                    )
            })
        {
            return Err(invalid(
                "episode observation or delivery belongs to another turn or authority",
            ));
        }
        let source_ref = episode.source_ref()?;
        let matches_delivery = record.perception_source_uses.iter().any(|usage| {
            usage.source == source_ref
                && episode.delivery.as_ref().is_some_and(|delivery| {
                    matches!(
                        &usage.delivery,
                        PerceptionReplyEvidenceV1::HostAttested { receipt_digest }
                            if receipt_digest == &delivery.receipt_sha256
                    )
                })
        });
        let observation_digest = episode
            .observation
            .as_ref()
            .map(|observation| {
                bm_core::compact_runtime::json::to_vec(observation)
                    .map(|bytes| sha256_prefixed(&bytes))
                    .map_err(|error| invalid(error.to_string()))
            })
            .transpose()?;
        let matches_observation = record.perception_source_uses.iter().any(|usage| {
            usage.source == source_ref
                && observation_digest.as_ref().is_some_and(|digest| {
                    matches!(
                        &usage.delivery,
                        PerceptionReplyEvidenceV1::BeetleObservation { observation_digest }
                            if observation_digest == digest
                    )
                })
        });
        if !seen.insert(source_ref.clone()) || !(matches_delivery || matches_observation) {
            return Err(invalid(
                "episode lacks exact Transcript source and receipt binding",
            ));
        }
        let key = episode.key()?;
        let mut edges = vec![transcript_edge_for_episode(record, &source_ref)?];
        match (&episode.media, &intake.media_bytes) {
            (Some(media), Some(bytes)) => {
                if bytes.len() != media.byte_len || sha256_prefixed(bytes.as_ref()) != media.sha256
                {
                    return Err(invalid("turn media bytes differ from typed owner"));
                }
                edges.push(PerceptionSourceDependentEdgeV1 {
                    kind: PerceptionSourceDependentKindV1::MediaEvidence,
                    memory_space_id: episode.memory_space_id.clone(),
                    subject_id: episode.subject_id.clone(),
                    relationship_id: episode.relationship_id.clone(),
                    owner_key: media.key.clone(),
                    owner_revision: None,
                    content_digest: media.sha256.clone(),
                });
                mutations.push(Mutation::PutBlob {
                    namespace: PERCEPTION_MEDIA_NAMESPACE.into(),
                    key: media.key.clone(),
                    bytes: bytes.to_vec(),
                });
                preconditions.push(Precondition::BlobAbsent {
                    namespace: PERCEPTION_MEDIA_NAMESPACE.into(),
                    key: media.key.clone(),
                });
            }
            (None, None) => {}
            _ => return Err(invalid("turn media bytes and typed owner must match")),
        }
        let root = PerceptionSourceDependentsRootV1::new(source_ref, edges)?;
        let historical =
            admit_new_episode_in_snapshot(snap, episode, max_entries, &mut preconditions)?;
        mutations.push(Mutation::PutJson {
            namespace: PERCEPTION_EPISODE_NAMESPACE.into(),
            key: key.clone(),
            value: bm_core::compact_runtime::json::to_value(episode)
                .map_err(|error| invalid(error.to_string()))?,
        });
        mutations.push(Mutation::PutJson {
            namespace: PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE.into(),
            key: key.clone(),
            value: bm_core::compact_runtime::json::to_value(root)
                .map_err(|error| invalid(error.to_string()))?,
        });
        mutations.push(Mutation::PutJson {
            namespace: PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE.into(),
            key: key.clone(),
            value: bm_core::compact_runtime::json::to_value(historical)
                .map_err(|error| invalid(error.to_string()))?,
        });
        merge_preconditions(
            &mut preconditions,
            [
                PERCEPTION_EPISODE_NAMESPACE,
                PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE,
                PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE,
                PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE,
            ]
            .into_iter()
            .map(|namespace| Precondition::JsonAbsent {
                namespace: namespace.into(),
                key: key.clone(),
            }),
        )?;
    }
    for usage in &record.perception_source_uses {
        let PerceptionReplyEvidenceV1::ReplayedOwner { owner } = &usage.delivery else {
            continue;
        };
        if !seen.insert(usage.source.clone()) {
            return Err(invalid("replayed source duplicates fresh episode"));
        }
        let source = &usage.source;
        let key = perception_episode_storage_key(
            &source.memory_space_id,
            &source.subject_id,
            &source.source,
            &source.episode_id,
        )?;
        let episode_value = snap
            .get_json(PERCEPTION_EPISODE_NAMESPACE, &key)?
            .ok_or_else(|| invalid("replayed episode is absent"))?;
        let episode: PerceptionEpisodeEvidenceV1 =
            bm_core::compact_runtime::json::from_value_ref(&episode_value)
                .map_err(|error| invalid(error.to_string()))?;
        episode.validate_contract()?;
        if episode.source_ref()? != *source {
            return Err(invalid("replayed episode differs from exact source"));
        }
        assert_episode_replay_allowed_in_snapshot(snap, source)?;
        merge_preconditions(
            &mut preconditions,
            validate_replay_owner_in_snapshot(
                snap,
                owner,
                source,
                episode.source_kind,
                record.mounted_relationship_id.as_deref(),
            )?,
        )?;
        let root_value = snap
            .get_json(PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE, &key)?
            .ok_or_else(|| invalid("replayed episode lacks dependents root"))?;
        let root: PerceptionSourceDependentsRootV1 =
            bm_core::compact_runtime::json::from_value_ref(&root_value)
                .map_err(|error| invalid(error.to_string()))?;
        root.validate_contract()?;
        if root.source != *source {
            return Err(invalid("replayed root differs from exact source"));
        }
        let mut edges = root.edges;
        edges.push(transcript_edge_for_episode(record, source)?);
        let next_root = PerceptionSourceDependentsRootV1::new(source.clone(), edges)?;
        mutations.push(Mutation::PutJson {
            namespace: PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE.into(),
            key: key.clone(),
            value: bm_core::compact_runtime::json::to_value(next_root)
                .map_err(|error| invalid(error.to_string()))?,
        });
        merge_preconditions(
            &mut preconditions,
            [
                Precondition::JsonExact {
                    namespace: PERCEPTION_EPISODE_NAMESPACE.into(),
                    key: key.clone(),
                    expected: episode_value,
                },
                Precondition::JsonAbsent {
                    namespace: PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE.into(),
                    key: key.clone(),
                },
                Precondition::JsonExact {
                    namespace: PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE.into(),
                    key,
                    expected: root_value,
                },
            ],
        )?;
    }
    let (count_mutations, count_preconditions) =
        plan_source_episode_count_delta_in_snapshot(snap, &mutations)?;
    mutations.extend(count_mutations);
    merge_preconditions(&mut preconditions, count_preconditions)?;
    Ok((mutations, preconditions))
}

impl PerceptionStore {
    pub(crate) fn plan_perception_episode_intake(
        &self,
        record: &TranscriptTurnRecord,
        episodes: &[PerceptionTurnEpisodeIntakeV1],
    ) -> Result<(Vec<Mutation>, Vec<Precondition>)> {
        let max_entries = self.storage.capacity().kv_max_entries;
        self.storage.with_snapshot(|snap| {
            plan_perception_episode_intake_in_snapshot(snap, record, episodes, max_entries)
        })
    }

    pub(crate) fn persist_perception_episode(
        &self,
        episode: PerceptionEpisodeEvidenceV1,
        media_bytes: Option<Arc<[u8]>>,
        event_scope: StoreEventScope,
        transaction_id: String,
        now_secs: u64,
    ) -> Result<(WriteCommitReport, PerceptionEpisodeSourceRef)> {
        episode.validate_contract()?;
        if episode.memory_space_id != event_scope.memory_space_id
            || episode.subject_id != event_scope.subject_id
        {
            return Err(invalid("episode owner differs from transaction scope"));
        }
        let source_ref = episode.source_ref()?;
        let key = episode.key()?;
        let max_entries = self.storage.capacity().kv_max_entries;
        let batch = self.storage.with_snapshot(|snap| {
            let value = bm_core::compact_runtime::json::to_value(&episode)
                .map_err(|error| invalid(error.to_string()))?;
            let media_edges = episode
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
            let dependents =
                PerceptionSourceDependentsRootV1::new(source_ref.clone(), media_edges)?;
            let mut preconditions = vec![
                Precondition::JsonAbsent {
                    namespace: PERCEPTION_EPISODE_NAMESPACE.into(),
                    key: key.clone(),
                },
                Precondition::JsonAbsent {
                    namespace: PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE.into(),
                    key: key.clone(),
                },
                Precondition::JsonAbsent {
                    namespace: PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE.into(),
                    key: key.clone(),
                },
                Precondition::JsonAbsent {
                    namespace: PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE.into(),
                    key: key.clone(),
                },
            ];
            let historical =
                admit_new_episode_in_snapshot(snap, &episode, max_entries, &mut preconditions)?;
            let mut mutations = vec![
                Mutation::PutJson {
                    namespace: PERCEPTION_EPISODE_NAMESPACE.into(),
                    key: key.clone(),
                    value,
                },
                Mutation::PutJson {
                    namespace: PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE.into(),
                    key: key.clone(),
                    value: bm_core::compact_runtime::json::to_value(&dependents)
                        .map_err(|error| invalid(error.to_string()))?,
                },
                Mutation::PutJson {
                    namespace: PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE.into(),
                    key: key.clone(),
                    value: bm_core::compact_runtime::json::to_value(historical)
                        .map_err(|error| invalid(error.to_string()))?,
                },
            ];
            match (&episode.media, media_bytes.as_ref()) {
                (Some(media), Some(bytes)) => {
                    if bytes.len() != media.byte_len
                        || sha256_prefixed(bytes.as_ref()) != media.sha256
                    {
                        return Err(invalid("persisted media differs from owner digest"));
                    }
                    let _ = parse_sha256_prefixed(&media.sha256, "media.sha256")?;
                    mutations.push(Mutation::PutBlob {
                        namespace: PERCEPTION_MEDIA_NAMESPACE.into(),
                        key: media.key.clone(),
                        bytes: bytes.to_vec(),
                    });
                    preconditions.push(Precondition::BlobAbsent {
                        namespace: PERCEPTION_MEDIA_NAMESPACE.into(),
                        key: media.key.clone(),
                    });
                }
                (None, None) => {}
                _ => {
                    return Err(invalid(
                        "media bytes and owner ref must be supplied together",
                    ))
                }
            }
            let (count_mutations, count_preconditions) =
                plan_source_episode_count_delta_in_snapshot(snap, &mutations)?;
            mutations.extend(count_mutations);
            merge_preconditions(&mut preconditions, count_preconditions)?;
            mutations.push(Mutation::AppendEvent(make_event(
                &transaction_id,
                "persist",
                MemoryStoreEventKind::MemoryWrite,
                &event_scope,
                PERCEPTION_EPISODE_NAMESPACE,
                &key,
                now_secs,
            )));
            let mut batch = WriteBatch::new(transaction_id.clone())
                .with_expected_generation(snap.generation()?);
            batch.preconditions = preconditions;
            batch.mutations = mutations;
            Ok(batch)
        })?;
        let report = self.storage.commit(batch)?;
        Ok((report, source_ref))
    }

    pub(crate) fn list_visual_memory_entries(
        &self,
        memory_space_id: &str,
        mounted_subject_id: &str,
        public_subject_id: &str,
        subject_incarnation: u64,
        relationship_id: Option<&str>,
    ) -> Result<Vec<VisualMemoryEntry>> {
        let authority = self.storage.runtime_budget_authority();
        let now_secs = crate::runtime::scoped_adapters::current_unix_secs();
        let runtime_budget = crate::RuntimeBudgetLease::active_report_shared(&authority)
            .unwrap_or_else(|| authority.current_report_shared(now_secs));
        self.list_visual_memory_entries_with_budget(
            &runtime_budget,
            now_secs,
            memory_space_id,
            mounted_subject_id,
            public_subject_id,
            subject_incarnation,
            relationship_id,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn list_visual_memory_entries_with_budget(
        &self,
        runtime_budget: &bm_core::budget::RuntimeBudgetReport,
        now_secs: u64,
        memory_space_id: &str,
        mounted_subject_id: &str,
        public_subject_id: &str,
        subject_incarnation: u64,
        relationship_id: Option<&str>,
    ) -> Result<Vec<VisualMemoryEntry>> {
        if runtime_budget.resource_snapshot.stale {
            return Err(Error::config_code(
                "visual_memory_list",
                "stale_runtime_resource_snapshot",
            ));
        }
        runtime_budget.validate_for_admission(now_secs)?;
        let capacity = crate::storage::config::StoreCapacityBudget::from_runtime_budget(
            runtime_budget.store_budget,
        );
        let page_size = (capacity.snapshot_max_bytes / (24 * 1024))
            .min(capacity.kv_max_entries / 2)
            .clamp(1, 64);
        let owner_prefix = perception_episode_owner_prefix(memory_space_id, mounted_subject_id)?;
        let mut entries = Vec::new();
        self.storage.with_snapshot(|snap| {
            let mut after: Option<String> = None;
            loop {
                let page_keys = snap.list_json_keys_prefix_window(
                    PERCEPTION_EPISODE_NAMESPACE,
                    &owner_prefix,
                    after.as_deref(),
                    page_size,
                )?;
                if page_keys.is_empty() {
                    break;
                }
                after = page_keys.last().cloned();
                let docs = snap.get_json_batch(PERCEPTION_EPISODE_NAMESPACE, &page_keys)?;
                let mut matched = Vec::new();
                for (key, value) in docs {
                    let episode: PerceptionEpisodeEvidenceV1 =
                        bm_core::compact_runtime::json::from_value(value)
                            .map_err(|error| invalid(error.to_string()))?;
                    episode.validate_contract()?;
                    if episode.key()? != key {
                        return Err(invalid("episode key mismatch"));
                    }
                    if episode.source.subject_incarnation != subject_incarnation
                        || episode.memory_space_id != memory_space_id
                        || episode.subject_id != mounted_subject_id
                        || episode.relationship_id.as_deref() != relationship_id
                    {
                        continue;
                    }
                    matched.push((key, episode));
                }
                if matched.is_empty() {
                    continue;
                }
                let matched_keys: Vec<String> = matched.iter().map(|(k, _)| k.clone()).collect();
                let mut tombstones = BTreeSet::new();
                for (tk, tv) in
                    snap.get_json_batch(PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE, &matched_keys)?
                {
                    let tomb: super::types::PerceptionEpisodeTombstoneV1 =
                        bm_core::compact_runtime::json::from_value(tv)
                            .map_err(|error| invalid(error.to_string()))?;
                    tomb.validate_contract()?;
                    if tomb.key()? != tk {
                        return Err(invalid("tombstone key mismatch"));
                    }
                    tombstones.insert(tk);
                }
                for (key, episode) in matched {
                    if tombstones.contains(&key) {
                        continue;
                    }
                    let mut source = episode.source_ref_validated()?;
                    source.subject_id = public_subject_id.into();
                    entries.push(VisualMemoryEntry {
                        source,
                        observed_at_unix_ms: episode.time.observed_at_unix_ms,
                        observation: episode.observation.map(|observation| observation.text),
                        media_available: episode.media.is_some(),
                    });
                }
            }
            Ok(())
        })?;
        entries.compact_sort_by(|left, right| {
            right
                .observed_at_unix_ms
                .cmp(&left.observed_at_unix_ms)
                .then_with(|| left.source.episode_id.cmp(&right.source.episode_id))
        });
        Ok(entries)
    }

    pub(crate) fn assert_episode_replay_allowed_observation(
        &self,
        source: &PerceptionEpisodeSourceRef,
    ) -> Result<Option<VisualObservation>> {
        self.assert_episode_replay_allowed(source)
            .map(|episode| episode.observation)
    }

    pub(crate) fn load_durable_perception_observation_for_long_term(
        &self,
        source: &PerceptionEpisodeSourceRef,
        memory_space_id: &str,
        mounted_subject_id: &str,
        mounted_relationship_id: Option<&str>,
        preconditions: &mut Vec<Precondition>,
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
        self.storage.with_snapshot(|snap| {
            let value = snap
                .get_json(PERCEPTION_EPISODE_NAMESPACE, &key)?
                .ok_or_else(|| {
                    Error::config(
                        "long_term_perception_source",
                        "episode owner is unavailable",
                    )
                })?;
            let episode: PerceptionEpisodeEvidenceV1 =
                bm_core::compact_runtime::json::from_value_ref(&value).map_err(|error| {
                    Error::config("long_term_perception_source", error.to_string())
                })?;
            if episode.source_ref()? != *source
                || episode.retention_ceiling < PerceptionRetentionCeiling::DurableSemantic
            {
                return Err(Error::config(
                    "long_term_perception_source",
                    "episode digest or retention differs",
                ));
            }
            if snap
                .get_json(PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE, &key)?
                .is_some()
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
            merge_preconditions(
                preconditions,
                [
                    Precondition::JsonExact {
                        namespace: PERCEPTION_EPISODE_NAMESPACE.to_string(),
                        key: key.clone(),
                        expected: value,
                    },
                    Precondition::JsonAbsent {
                        namespace: PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE.to_string(),
                        key,
                    },
                ],
            )?;
            Ok((observation, episode.source_kind))
        })
    }
}

/// Validates and extracts media blob owner references from a scoped projection document slice.
pub(crate) fn scoped_visual_media_owners(
    memory_space_id: &str,
    mounted_subject_id: Option<&str>,
    docs: &[(&str, &str, &Value)],
) -> Result<BTreeMap<String, super::types::PerceptionMediaOwnerRefV1>> {
    let mut roots = BTreeMap::new();
    let mut root_count = 0usize;
    for &(ns, key, value) in docs {
        if ns == PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE {
            root_count += 1;
            roots.insert(key, value);
        }
    }
    if roots.len() != root_count {
        return Err(Error::config(
            "store_scoped_visual_media",
            "duplicate source root in selected projection",
        ));
    }
    let mut owners = BTreeMap::new();
    let mut episode_keys = BTreeSet::new();
    for &(ns, key, value) in docs {
        if ns != PERCEPTION_EPISODE_NAMESPACE {
            continue;
        }
        let episode: PerceptionEpisodeEvidenceV1 =
            bm_core::compact_runtime::json::from_value_ref(value)
                .map_err(|error| Error::config("store_scoped_visual_media", error.to_string()))?;
        episode.validate_contract()?;
        if episode.key()? != key
            || episode.memory_space_id != memory_space_id
            || mounted_subject_id != Some(episode.subject_id.as_str())
        {
            return Err(Error::config(
                "store_scoped_visual_media",
                "visual episode escapes the selected subject scope",
            ));
        }
        if !episode_keys.insert(key) {
            return Err(Error::config(
                "store_scoped_visual_media",
                "duplicate visual episode in selected projection",
            ));
        }
        let root_value = roots.get(key).ok_or_else(|| {
            Error::config(
                "store_scoped_visual_media",
                "visual episode lacks its dependents root",
            )
        })?;
        let root: PerceptionSourceDependentsRootV1 =
            bm_core::compact_runtime::json::from_value_ref(root_value)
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
