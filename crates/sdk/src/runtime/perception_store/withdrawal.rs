//! Episode deletion planning, reverse-edge withdrawal, Soul source closure, and turn taints.

use std::collections::{BTreeMap, BTreeSet};

use bm_core::memory::{
    CanonicalTurnCommitmentV1, LongTermMemoryVersionMaterial, PerceptionEpisodeSourceRef,
    PerceptionSourceDependentEdgeV1, PerceptionSourceDependentKindV1,
    PerceptionSourceDependentsRootV1, SubjectSoulRevisionMaterialV1, SubjectSoulScopeManifestV1,
    SubjectSoulSourceRefV1, TranscriptTurnHeader, TranscriptTurnRecord,
};
use bm_core::Result;
use serde_json::Value;

use crate::runtime::recall_store::LONG_TERM_VERSION_MATERIAL_NAMESPACE;
use crate::runtime::soul_store::keys::{
    subject_soul_scope_key, SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE,
    SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE, SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE,
};
use crate::storage::backend::StorageSnapshot;
use crate::storage::types::{Mutation, Precondition};

use super::episode_contract::perception_episode_storage_key;
use super::episodes::PerceptionEpisodeDeletionPlan;
use super::graph_and_replay::live_soul_edges_for_source;
use super::types::{
    PerceptionEpisodeEvidenceV1, PerceptionEpisodeTombstoneV1, PerceptionHistoricalAuthorizationV1,
};
use super::{
    invalid, parse_sha256_prefixed, PerceptionStore, PERCEPTION_EPISODE_NAMESPACE,
    PERCEPTION_EPISODE_SCHEMA_VERSION, PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE,
    PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE, PERCEPTION_MEDIA_NAMESPACE,
    PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE,
};

fn load_root_for_update(
    snap: &dyn StorageSnapshot,
    changed: &mut BTreeMap<String, (PerceptionSourceDependentsRootV1, Value)>,
    source: &PerceptionEpisodeSourceRef,
) -> Result<String> {
    let key = perception_episode_storage_key(
        &source.memory_space_id,
        &source.subject_id,
        &source.source,
        &source.episode_id,
    )?;
    if !changed.contains_key(&key) {
        let value = snap
            .get_json(PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE, &key)?
            .ok_or_else(|| invalid("visual source dependents root is missing"))?;
        let root: PerceptionSourceDependentsRootV1 =
            bm_core::compact_runtime::json::from_value_ref(&value)
                .map_err(|error| invalid(error.to_string()))?;
        root.validate_contract()?;
        if root.source != *source {
            return Err(invalid("visual source dependents root differs from source"));
        }
        changed.insert(key.clone(), (root, value));
    }
    Ok(key)
}

impl PerceptionStore {
    pub(crate) fn plan_perception_episode_deletion(
        &self,
        source_ref: &PerceptionEpisodeSourceRef,
        now_secs: u64,
    ) -> Result<Option<PerceptionEpisodeDeletionPlan>> {
        source_ref
            .validate_contract()
            .map_err(|error| invalid(error.to_string()))?;
        let key = perception_episode_storage_key(
            &source_ref.memory_space_id,
            &source_ref.subject_id,
            &source_ref.source,
            &source_ref.episode_id,
        )?;
        self.storage.with_snapshot(|snap| {
            let active = snap.get_json(PERCEPTION_EPISODE_NAMESPACE, &key)?;
            let Some(ep_value) = active else {
                if let Some(tomb_val) =
                    snap.get_json(PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE, &key)?
                {
                    let tombstone: PerceptionEpisodeTombstoneV1 =
                        bm_core::compact_runtime::json::from_value(tomb_val)
                            .map_err(|error| invalid(error.to_string()))?;
                    if tombstone.withdrawn_content_digest == source_ref.content_digest {
                        return Ok(None);
                    }
                }
                return Err(invalid(
                    "episode source is absent or differs from tombstone",
                ));
            };
            let episode: PerceptionEpisodeEvidenceV1 =
                bm_core::compact_runtime::json::from_value_ref(&ep_value)
                    .map_err(|error| invalid(error.to_string()))?;
            if episode.source_ref()? != *source_ref {
                return Err(invalid("episode source differs from requested withdrawal"));
            }
            let root_val = snap
                .get_json(PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE, &key)?
                .ok_or_else(|| invalid("episode dependents root is missing"))?;
            let root: PerceptionSourceDependentsRootV1 =
                bm_core::compact_runtime::json::from_value_ref(&root_val)
                    .map_err(|error| invalid(error.to_string()))?;
            root.validate_contract()?;
            if root.source != *source_ref {
                return Err(invalid(
                    "episode dependents differ from requested withdrawal",
                ));
            }
            let hist_val = snap
                .get_json(PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE, &key)?
                .ok_or_else(|| invalid("episode historical authorization is missing"))?;
            let historical: PerceptionHistoricalAuthorizationV1 =
                bm_core::compact_runtime::json::from_value_ref(&hist_val)
                    .map_err(|error| invalid(error.to_string()))?;
            historical.validate_episode(&episode)?;
            let tombstone = PerceptionEpisodeTombstoneV1 {
                schema_version: PERCEPTION_EPISODE_SCHEMA_VERSION,
                memory_space_id: source_ref.memory_space_id.clone(),
                subject_id: source_ref.subject_id.clone(),
                source: source_ref.source.clone(),
                revoke_epoch: source_ref.revoke_epoch,
                episode_id: source_ref.episode_id.clone(),
                withdrawn_content_digest: source_ref.content_digest.clone(),
                deleted_at_unix_secs: now_secs,
            };
            tombstone.validate_contract()?;
            let mut mutations = vec![
                Mutation::DeleteJson {
                    namespace: PERCEPTION_EPISODE_NAMESPACE.into(),
                    key: key.clone(),
                },
                Mutation::PutJson {
                    namespace: PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE.into(),
                    key: key.clone(),
                    value: bm_core::compact_runtime::json::to_value(&tombstone)
                        .map_err(|error| invalid(error.to_string()))?,
                },
                Mutation::DeleteJson {
                    namespace: PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE.into(),
                    key: key.clone(),
                },
                Mutation::DeleteJson {
                    namespace: PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE.into(),
                    key: key.clone(),
                },
            ];
            let mut preconditions = vec![
                Precondition::JsonExact {
                    namespace: PERCEPTION_EPISODE_NAMESPACE.into(),
                    key: key.clone(),
                    expected: ep_value,
                },
                Precondition::JsonAbsent {
                    namespace: PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE.into(),
                    key: key.clone(),
                },
                Precondition::JsonExact {
                    namespace: PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE.into(),
                    key: key.clone(),
                    expected: root_val,
                },
                Precondition::JsonExact {
                    namespace: PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE.into(),
                    key,
                    expected: hist_val,
                },
            ];
            if let Some(media) = &episode.media {
                mutations.push(Mutation::DeleteBlob {
                    namespace: PERCEPTION_MEDIA_NAMESPACE.into(),
                    key: media.key.clone(),
                });
                preconditions.push(Precondition::BlobExactSha256 {
                    namespace: PERCEPTION_MEDIA_NAMESPACE.into(),
                    key: media.key.clone(),
                    expected_sha256: parse_sha256_prefixed(&media.sha256, "media.sha256")?,
                });
            }
            Ok(Some(PerceptionEpisodeDeletionPlan {
                dependents: root,
                mutations,
                preconditions,
            }))
        })
    }

    pub(crate) fn plan_perception_long_term_root_edges(
        &self,
        mutations: &[Mutation],
    ) -> Result<(Vec<Mutation>, Vec<Precondition>)> {
        self.plan_perception_transcript_withdrawal(&[], mutations)
    }

    pub(crate) fn plan_perception_transcript_withdrawal(
        &self,
        changed_records: &[(TranscriptTurnRecord, TranscriptTurnRecord)],
        material_mutations: &[Mutation],
    ) -> Result<(Vec<Mutation>, Vec<Precondition>)> {
        self.storage.with_snapshot(|snap| {
            plan_perception_transcript_withdrawal_in_snapshot(
                snap,
                changed_records,
                material_mutations,
            )
        })
    }
}

pub(crate) fn plan_perception_transcript_withdrawal_in_snapshot(
    snap: &dyn StorageSnapshot,
    changed_records: &[(TranscriptTurnRecord, TranscriptTurnRecord)],
    material_mutations: &[Mutation],
) -> Result<(Vec<Mutation>, Vec<Precondition>)> {
    let mut out = (Vec::new(), Vec::new());
    let mut changed = BTreeMap::<String, (PerceptionSourceDependentsRootV1, Value)>::new();
    for (before, after) in changed_records {
        if before.perception_source_uses.is_empty() {
            continue;
        }
        let owner_key =
            TranscriptTurnHeader::storage_key_for(&before.key, &before.subject, &before.turn_id);
        let before_digest = CanonicalTurnCommitmentV1::from_turn_record(before)?
            .perception_dependent_digest(before.lifecycle_state)?;
        if after.perception_source_uses.is_empty() {
            for use_ref in &before.perception_source_uses {
                let key = load_root_for_update(snap, &mut changed, &use_ref.source)?;
                let (root, _) = changed.get_mut(&key).expect("root inserted above");
                let prior_len = root.edges.len();
                root.edges.retain(|edge| {
                    !(edge.kind == PerceptionSourceDependentKindV1::TranscriptTurn
                        && edge.owner_key == owner_key
                        && edge.owner_revision == Some(before.sequence)
                        && edge.content_digest == before_digest)
                });
                if root.edges.len() + 1 != prior_len {
                    return Err(invalid("exact Transcript edge is missing or duplicated"));
                }
            }
        } else {
            let after_digest = CanonicalTurnCommitmentV1::from_turn_record(after)?
                .perception_dependent_digest(after.lifecycle_state)?;
            if before_digest == after_digest {
                continue;
            }
            for use_ref in &before.perception_source_uses {
                let key = load_root_for_update(snap, &mut changed, &use_ref.source)?;
                let (root, _) = changed.get_mut(&key).expect("root inserted above");
                let prior_len = root.edges.len();
                root.edges.retain(|edge| {
                    !(edge.kind == PerceptionSourceDependentKindV1::TranscriptTurn
                        && edge.owner_key == owner_key
                        && edge.owner_revision == Some(before.sequence)
                        && edge.content_digest == before_digest)
                });
                if root.edges.len() + 1 != prior_len {
                    return Err(invalid("exact Transcript edge is missing or duplicated"));
                }
                let next_edge = PerceptionSourceDependentEdgeV1 {
                    kind: PerceptionSourceDependentKindV1::TranscriptTurn,
                    memory_space_id: use_ref.source.memory_space_id.clone(),
                    subject_id: use_ref.source.subject_id.clone(),
                    relationship_id: use_ref.source.relationship_id.clone(),
                    owner_key: owner_key.clone(),
                    owner_revision: Some(after.sequence),
                    content_digest: after_digest.clone(),
                };
                next_edge.validate_for(&use_ref.source)?;
                if root.edges.contains(&next_edge) {
                    return Err(invalid("updated Transcript edge already exists"));
                }
                root.edges.push(next_edge);
            }
        }
    }
    for mutation in material_mutations {
        let (owner_key, material, inserting) = match mutation {
            Mutation::PutJson {
                namespace,
                key,
                value,
            } if namespace == LONG_TERM_VERSION_MATERIAL_NAMESPACE => (
                key,
                bm_core::compact_runtime::json::from_value_ref::<LongTermMemoryVersionMaterial>(
                    value,
                )
                .map_err(|error| invalid(error.to_string()))?,
                true,
            ),
            Mutation::DeleteJson { namespace, key }
                if namespace == LONG_TERM_VERSION_MATERIAL_NAMESPACE =>
            {
                let value = snap
                    .get_json(namespace, key)?
                    .ok_or_else(|| invalid("deleted visual material is missing"))?;
                (
                    key,
                    bm_core::compact_runtime::json::from_value::<LongTermMemoryVersionMaterial>(
                        value,
                    )
                    .map_err(|error| invalid(error.to_string()))?,
                    false,
                )
            }
            _ => continue,
        };
        for source in &material.governed_content.perception_sources {
            let key = load_root_for_update(snap, &mut changed, source)?;
            let (root, _) = changed.get_mut(&key).expect("root inserted above");
            let edge = PerceptionSourceDependentEdgeV1 {
                kind: PerceptionSourceDependentKindV1::LongTermOwnerRevision,
                memory_space_id: source.memory_space_id.clone(),
                subject_id: source.subject_id.clone(),
                relationship_id: source.relationship_id.clone(),
                owner_key: owner_key.clone(),
                owner_revision: Some(material.owner_revision),
                content_digest: format!("sha256:{}", material.content_digest),
            };
            edge.validate_for(source)?;
            if inserting {
                if root.edges.contains(&edge) {
                    return Err(invalid("visual long-term material edge already exists"));
                }
                root.edges.push(edge);
            } else {
                let prior_len = root.edges.len();
                root.edges.retain(|candidate| candidate != &edge);
                if root.edges.len() + 1 != prior_len {
                    return Err(invalid(
                        "visual long-term material edge is missing or duplicated",
                    ));
                }
            }
        }
    }
    for (key, (root, before)) in changed {
        let next = PerceptionSourceDependentsRootV1::new(root.source, root.edges)?;
        out.1.push(Precondition::JsonExact {
            namespace: PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE.into(),
            key: key.clone(),
            expected: before,
        });
        out.0.push(Mutation::PutJson {
            namespace: PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE.into(),
            key,
            value: bm_core::compact_runtime::json::to_value(next)
                .map_err(|error| invalid(error.to_string()))?,
        });
    }
    Ok(out)
}

impl PerceptionStore {
    pub(crate) fn append_perception_soul_source_closure(
        &self,
        mutations: &mut Vec<Mutation>,
        preconditions: &mut Vec<Precondition>,
    ) -> Result<()> {
        self.storage.with_snapshot(|snap| {
            append_perception_soul_source_closure_in_snapshot(snap, mutations, preconditions)
        })
    }
}

pub(crate) fn append_perception_soul_source_closure_in_snapshot(
    snap: &dyn StorageSnapshot,
    mutations: &mut Vec<Mutation>,
    preconditions: &mut Vec<Precondition>,
) -> Result<()> {
    let soul_mutations = mutations
        .iter()
        .filter(|mutation| match mutation {
            Mutation::PutJson { namespace, .. } | Mutation::DeleteJson { namespace, .. } => {
                namespace == SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE
                    || namespace == SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE
            }
            _ => false,
        })
        .collect::<Vec<_>>();
    if soul_mutations.is_empty() {
        return Ok(());
    }
    let mut scope_keys = BTreeSet::new();
    let mut material_keys = BTreeSet::new();
    let mut manifest_values = Vec::new();
    for mutation in &soul_mutations {
        match mutation {
            Mutation::PutJson {
                namespace,
                key,
                value,
            } if namespace == SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE => {
                scope_keys.insert(key.clone());
                manifest_values.push(value.clone());
            }
            Mutation::DeleteJson { namespace, key }
                if namespace == SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE =>
            {
                scope_keys.insert(key.clone());
            }
            Mutation::PutJson {
                namespace,
                key,
                value,
            } if namespace == SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE => {
                material_keys.insert(key.clone());
                let material: SubjectSoulRevisionMaterialV1 =
                    bm_core::compact_runtime::json::from_value_ref(value)
                        .map_err(|error| invalid(error.to_string()))?;
                scope_keys.insert(subject_soul_scope_key(
                    &material.memory_space_id,
                    &material.subject_id,
                    &material.soul_id,
                )?);
            }
            Mutation::DeleteJson { namespace, key }
                if namespace == SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE =>
            {
                material_keys.insert(key.clone());
                let old = snap
                    .get_json(namespace, key)?
                    .ok_or_else(|| invalid("deleted Soul material is absent"))?;
                let material: SubjectSoulRevisionMaterialV1 =
                    bm_core::compact_runtime::json::from_value(old)
                        .map_err(|error| invalid(error.to_string()))?;
                scope_keys.insert(subject_soul_scope_key(
                    &material.memory_space_id,
                    &material.subject_id,
                    &material.soul_id,
                )?);
            }
            _ => {}
        }
    }
    let mut before = BTreeMap::new();
    for key in &scope_keys {
        for ns in [
            SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE,
            SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE,
        ] {
            if let Some(value) = snap.get_json(ns, key)? {
                if ns == SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE {
                    manifest_values.push(value.clone());
                }
                before.insert((ns.to_string(), key.clone()), value);
            }
        }
    }
    for value in manifest_values {
        let manifest: SubjectSoulScopeManifestV1 =
            bm_core::compact_runtime::json::from_value(value)
                .map_err(|error| invalid(error.to_string()))?;
        manifest
            .validate_contract()
            .map_err(|error| invalid(error.to_string()))?;
        for entry in manifest.entries {
            if entry.namespace == SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE {
                material_keys.insert(entry.physical_key);
            }
        }
    }
    for key in &material_keys {
        if let Some(value) = snap.get_json(SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE, key)? {
            before.insert(
                (
                    SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE.to_string(),
                    key.clone(),
                ),
                value,
            );
        }
    }
    let mut after = before.clone();
    let mut affected = BTreeSet::<PerceptionEpisodeSourceRef>::new();
    {
        let mut add_sources = |namespace: &str, value: &Value| -> Result<()> {
            let sources = if namespace == SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE {
                let material: SubjectSoulRevisionMaterialV1 =
                    bm_core::compact_runtime::json::from_value_ref(value)
                        .map_err(|error| invalid(error.to_string()))?;
                material.source_lineage
            } else {
                let manifest: SubjectSoulScopeManifestV1 =
                    bm_core::compact_runtime::json::from_value_ref(value)
                        .map_err(|error| invalid(error.to_string()))?;
                manifest
                    .entries
                    .into_iter()
                    .flat_map(|entry| entry.source_lineage)
                    .collect()
            };
            for source in sources {
                if let SubjectSoulSourceRefV1::Perception(source) = source {
                    source.validate_contract()?;
                    affected.insert(source);
                }
            }
            Ok(())
        };
        for mutation in &soul_mutations {
            let (ns, key, next) = match mutation {
                Mutation::PutJson {
                    namespace,
                    key,
                    value,
                } => (namespace.as_str(), key.as_str(), Some(value)),
                Mutation::DeleteJson { namespace, key } => (namespace.as_str(), key.as_str(), None),
                _ => unreachable!(),
            };
            if let Some(prev) = before.get(&(ns.into(), key.into())) {
                add_sources(ns, prev)?;
            }
            if let Some(value) = next {
                add_sources(ns, value)?;
                after.insert((ns.into(), key.into()), (*value).clone());
            } else {
                after.remove(&(ns.into(), key.into()));
            }
        }
    }
    drop(soul_mutations);
    for mutation in mutations.iter() {
        match mutation {
            Mutation::PutJson {
                namespace,
                key,
                value,
            } if namespace == SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE => {
                after.insert((namespace.clone(), key.clone()), value.clone());
            }
            Mutation::DeleteJson { namespace, key }
                if namespace == SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE =>
            {
                after.remove(&(namespace.clone(), key.clone()));
            }
            _ => {}
        }
    }
    for source in affected {
        let key = perception_episode_storage_key(
            &source.memory_space_id,
            &source.subject_id,
            &source.source,
            &source.episode_id,
        )?;
        let old_soul = live_soul_edges_for_source(&before, &source)?;
        let new_soul = live_soul_edges_for_source(&after, &source)?;
        if old_soul.is_empty() && new_soul.is_empty() {
            continue;
        }
        if mutations.iter().any(|m| {
            matches!(m, Mutation::DeleteJson { namespace, key: dk }
                if namespace == PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE && dk == &key)
        }) {
            if !new_soul.is_empty() {
                return Err(invalid("Soul keeps a source whose episode root is deleted"));
            }
            continue;
        }
        let planned = mutations.iter().position(|m| {
            matches!(m, Mutation::PutJson { namespace, key: pk, .. }
                if namespace == PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE && pk == &key)
        });
        let (root_value, current_value) = if let Some(idx) = planned {
            let Mutation::PutJson { value, .. } = &mutations[idx] else {
                unreachable!()
            };
            (value.clone(), None)
        } else {
            let doc = snap
                .get_json(PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE, &key)?
                .ok_or_else(|| invalid("Soul visual source lacks an existing episode root"))?;
            (doc.clone(), Some(doc))
        };
        let root: PerceptionSourceDependentsRootV1 =
            bm_core::compact_runtime::json::from_value(root_value)
                .map_err(|error| invalid(error.to_string()))?;
        root.validate_contract()?;
        if root.source != source {
            return Err(invalid("Soul visual source root differs from episode"));
        }
        let mut edges: Vec<_> = root
            .edges
            .into_iter()
            .filter(|e| !old_soul.contains(e))
            .collect();
        edges.extend(new_soul);
        let updated = PerceptionSourceDependentsRootV1::new(source.clone(), edges)?;
        let updated_val = bm_core::compact_runtime::json::to_value(updated)
            .map_err(|error| invalid(error.to_string()))?;
        if let Some(idx) = planned {
            let Mutation::PutJson { value, .. } = &mut mutations[idx] else {
                unreachable!()
            };
            *value = updated_val;
        } else if current_value.as_ref() != Some(&updated_val) {
            mutations.push(Mutation::PutJson {
                namespace: PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE.into(),
                key: key.clone(),
                value: updated_val,
            });
            super::merge_preconditions(
                preconditions,
                [Precondition::JsonExact {
                    namespace: PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE.into(),
                    key,
                    expected: current_value
                        .ok_or_else(|| invalid("Soul root CAS lacks a before-image"))?,
                }],
            )?;
        }
    }
    Ok(())
}
