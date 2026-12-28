//! Source authorization, retention bans, episode counts, policy manifest anchors, and fences.

use std::collections::BTreeMap;

use bm_core::memory::{
    MemoryLongTermGovernancePolicy, PerceptionEpisodeSourceRef, PerceptionRetentionCeiling,
    PerceptionScope, PerceptionSourceKey, PerceptionSourceKind,
    LONG_TERM_GOVERNANCE_POLICY_NAMESPACE,
};
use bm_core::Result;

use crate::runtime::recall_store::manifests::{
    control_plane_scope_manifest_key, ControlPlaneScopeManifest,
    CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE,
};
use crate::storage::backend::StorageSnapshot;
use crate::storage::types::{
    MemoryStoreEventKind, Mutation, Precondition, StoreEventScope, WriteBatch, WriteCommitReport,
};

use super::episode_contract::{
    perception_episode_storage_key, perception_source_fence_key, policy_blocks_broad_visual,
};
use super::types::{
    PerceptionEpisodeEvidenceV1, PerceptionHistoricalAuthorizationV1,
    PerceptionSourceAuthorizationV1, PerceptionSourceEpisodeCountV1, PerceptionSourceFenceV1,
    PerceptionSourceRetentionBanV1,
};
use super::{
    invalid, make_event, PerceptionStore, PERCEPTION_EPISODE_NAMESPACE,
    PERCEPTION_EPISODE_SCHEMA_VERSION, PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE,
    PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE, PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE,
    PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE, PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE,
    PERCEPTION_SOURCE_FENCE_NAMESPACE, PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE,
};

pub(crate) fn policy_snapshot_from_precondition(
    precondition: &Precondition,
) -> Result<(u64, Option<String>)> {
    match precondition {
        Precondition::JsonAbsent { .. } => Ok((0, None)),
        Precondition::JsonExact { expected, .. } => {
            let manifest: ControlPlaneScopeManifest =
                bm_core::compact_runtime::json::from_value_ref(expected)
                    .map_err(|error| invalid(error.to_string()))?;
            Ok((manifest.revision, Some(manifest.entries_digest)))
        }
        _ => Err(invalid("expected a policy document precondition")),
    }
}

pub(crate) fn policy_manifest_precondition_in_snapshot(
    snap: &dyn StorageSnapshot,
    memory_space_id: &str,
    max_entries: usize,
) -> Result<Precondition> {
    policy_manifest_precondition_with_reader(memory_space_id, max_entries, &mut |ns, k| {
        snap.get_json(ns, k)
    })
}

pub(crate) fn policy_manifest_precondition_with_reader(
    memory_space_id: &str,
    max_entries: usize,
    read_json: &mut dyn FnMut(&str, &str) -> Result<Option<serde_json::Value>>,
) -> Result<Precondition> {
    let key = control_plane_scope_manifest_key(memory_space_id, memory_space_id)?;
    match read_json(CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE, &key)? {
        Some(value) => {
            let manifest: ControlPlaneScopeManifest =
                bm_core::compact_runtime::json::from_value_ref(&value)
                    .map_err(|error| invalid(error.to_string()))?;
            manifest.validate(max_entries)?;
            if manifest.physical_key != key
                || manifest.memory_space_id != memory_space_id
                || manifest.mounted_subject_id != memory_space_id
            {
                return Err(invalid("policy manifest differs from visual scope"));
            }
            Ok(Precondition::JsonExact {
                namespace: CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE.into(),
                key,
                expected: value,
            })
        }
        None => Ok(Precondition::JsonAbsent {
            namespace: CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE.into(),
            key,
        }),
    }
}

pub(crate) fn broad_visual_retention_blocked_in_snapshot(
    snap: &dyn StorageSnapshot,
    memory_space_id: &str,
    subject_id: &str,
    now_secs: u64,
    max_entries: usize,
) -> Result<bool> {
    broad_visual_retention_blocked_with_reader(
        memory_space_id,
        subject_id,
        now_secs,
        max_entries,
        &mut |ns, k| snap.get_json(ns, k),
    )
}

pub(crate) fn broad_visual_retention_blocked_with_reader(
    memory_space_id: &str,
    subject_id: &str,
    now_secs: u64,
    max_entries: usize,
    read_json: &mut dyn FnMut(&str, &str) -> Result<Option<serde_json::Value>>,
) -> Result<bool> {
    let key = control_plane_scope_manifest_key(memory_space_id, memory_space_id)?;
    let Some(value) = read_json(CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE, &key)? else {
        return Ok(false);
    };
    let manifest: ControlPlaneScopeManifest =
        bm_core::compact_runtime::json::from_value_ref(&value)
            .map_err(|error| invalid(error.to_string()))?;
    manifest.validate(max_entries)?;
    if manifest.physical_key != key {
        return Err(invalid("visual policy manifest key mismatch"));
    }
    for entry in manifest
        .entries
        .iter()
        .filter(|entry| entry.namespace == LONG_TERM_GOVERNANCE_POLICY_NAMESPACE)
    {
        let entry_value = read_json(&entry.namespace, &entry.key)?
            .ok_or_else(|| invalid("visual policy manifest owner is missing"))?;
        entry.validate_value(&entry_value)?;
        let policy: MemoryLongTermGovernancePolicy =
            bm_core::compact_runtime::json::from_value_ref(&entry_value)
                .map_err(|error| invalid(error.to_string()))?;
        if policy_blocks_broad_visual(&policy, memory_space_id, subject_id, now_secs)? {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(crate) fn assert_episode_replay_allowed_in_snapshot(
    snap: &dyn StorageSnapshot,
    source: &PerceptionEpisodeSourceRef,
) -> Result<PerceptionEpisodeEvidenceV1> {
    assert_episode_replay_allowed_with_reader(source, &mut |ns, k| snap.get_json(ns, k))
}

pub(crate) fn assert_episode_replay_allowed_with_reader(
    source: &PerceptionEpisodeSourceRef,
    read_json: &mut dyn FnMut(&str, &str) -> Result<Option<serde_json::Value>>,
) -> Result<PerceptionEpisodeEvidenceV1> {
    source.validate_contract()?;
    let key = perception_episode_storage_key(
        &source.memory_space_id,
        &source.subject_id,
        &source.source,
        &source.episode_id,
    )?;
    let value = read_json(PERCEPTION_EPISODE_NAMESPACE, &key)?
        .ok_or_else(|| invalid("replayed episode is absent"))?;
    let episode: PerceptionEpisodeEvidenceV1 = bm_core::compact_runtime::json::from_value(value)
        .map_err(|error| invalid(error.to_string()))?;
    episode.validate_contract()?;
    if episode.source_ref()? != *source
        || read_json(PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE, &key)?.is_some()
    {
        return Err(invalid("replayed episode is missing or withdrawn"));
    }
    let hist_value = read_json(PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE, &key)?
        .ok_or_else(|| invalid("replayed episode lacks historical authorization"))?;
    let historical: PerceptionHistoricalAuthorizationV1 =
        bm_core::compact_runtime::json::from_value(hist_value)
            .map_err(|error| invalid(error.to_string()))?;
    historical.validate_episode(&episode)?;
    let root_value = read_json(PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE, &key)?
        .ok_or_else(|| invalid("replayed episode lacks dependents root"))?;
    let root: bm_core::memory::PerceptionSourceDependentsRootV1 =
        bm_core::compact_runtime::json::from_value(root_value)
            .map_err(|error| invalid(error.to_string()))?;
    root.validate_contract()?;
    if root.source != *source {
        return Err(invalid("replayed episode root differs from source"));
    }
    let identity = perception_source_fence_key(
        &source.memory_space_id,
        &source.subject_id,
        source.relationship_id.as_deref(),
        &source.source,
    )?;
    if read_json(PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE, &identity)?.is_some() {
        return Err(invalid("replayed episode source is durably forbidden"));
    }
    Ok(episode)
}

pub(crate) fn plan_source_episode_count_delta_in_snapshot(
    snap: &dyn StorageSnapshot,
    mutations: &[Mutation],
) -> Result<(Vec<Mutation>, Vec<Precondition>)> {
    let mut by_identity = BTreeMap::<String, (PerceptionEpisodeEvidenceV1, i128)>::new();
    for mutation in mutations {
        let (episode, delta) = match mutation {
            Mutation::PutJson {
                namespace, value, ..
            } if namespace == PERCEPTION_EPISODE_NAMESPACE => {
                let episode: PerceptionEpisodeEvidenceV1 =
                    bm_core::compact_runtime::json::from_value_ref(value)
                        .map_err(|error| invalid(error.to_string()))?;
                episode.validate_contract()?;
                (episode, 1_i128)
            }
            Mutation::DeleteJson { namespace, key }
                if namespace == PERCEPTION_EPISODE_NAMESPACE =>
            {
                let value = snap
                    .get_json(PERCEPTION_EPISODE_NAMESPACE, key)?
                    .ok_or_else(|| invalid("deleted episode count owner is absent"))?;
                let episode: PerceptionEpisodeEvidenceV1 =
                    bm_core::compact_runtime::json::from_value(value)
                        .map_err(|error| invalid(error.to_string()))?;
                episode.validate_contract()?;
                if episode.key()? != *key {
                    return Err(invalid("deleted episode count owner key mismatch"));
                }
                (episode, -1_i128)
            }
            _ => continue,
        };
        let identity_key = perception_source_fence_key(
            &episode.memory_space_id,
            &episode.subject_id,
            episode.relationship_id.as_deref(),
            &episode.source,
        )?;
        let entry = by_identity
            .entry(identity_key)
            .or_insert_with(|| (episode.clone(), 0));
        entry.1 += delta;
    }
    let mut count_mutations = Vec::new();
    let mut preconditions = Vec::new();
    for (key, (episode, delta)) in by_identity {
        let old_value = snap.get_json(PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE, &key)?;
        let (old_revision, old_count) = match &old_value {
            Some(value) => {
                let old: PerceptionSourceEpisodeCountV1 =
                    bm_core::compact_runtime::json::from_value_ref(value)
                        .map_err(|error| invalid(error.to_string()))?;
                old.validate_contract()?;
                if old.key()? != key {
                    return Err(invalid("episode count identity mismatch"));
                }
                (old.revision, old.active_count)
            }
            None => (0, 0),
        };
        let next_count = (i128::from(old_count) + delta)
            .try_into()
            .map_err(|_| invalid("episode count would underflow or overflow"))?;
        let next = PerceptionSourceEpisodeCountV1::from_episode(
            &episode,
            old_revision.saturating_add(1),
            next_count,
        );
        next.validate_contract()?;
        preconditions.push(match old_value {
            Some(expected) => Precondition::JsonExact {
                namespace: PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE.into(),
                key: key.clone(),
                expected,
            },
            None => Precondition::JsonAbsent {
                namespace: PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE.into(),
                key: key.clone(),
            },
        });
        count_mutations.push(Mutation::PutJson {
            namespace: PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE.into(),
            key,
            value: bm_core::compact_runtime::json::to_value(next)
                .map_err(|error| invalid(error.to_string()))?,
        });
    }
    Ok((count_mutations, preconditions))
}

impl PerceptionStore {
    pub(crate) fn broad_visual_retention_blocked_at(
        &self,
        memory_space_id: &str,
        subject_id: &str,
        now_secs: u64,
    ) -> Result<bool> {
        let max_entries = self.storage.capacity().kv_max_entries;
        let mut out = false;
        self.storage.with_snapshot(|snap| {
            out = broad_visual_retention_blocked_in_snapshot(
                snap,
                memory_space_id,
                subject_id,
                now_secs,
                max_entries,
            )?;
            Ok(())
        })?;
        Ok(out)
    }

    pub(crate) fn current_perception_policy_manifest(
        &self,
        memory_space_id: &str,
    ) -> Result<(u64, Option<String>)> {
        let max_entries = self.storage.capacity().kv_max_entries;
        let mut out = (0, None);
        self.storage.with_snapshot(|snap| {
            let pre = policy_manifest_precondition_in_snapshot(snap, memory_space_id, max_entries)?;
            out = policy_snapshot_from_precondition(&pre)?;
            Ok(())
        })?;
        Ok(out)
    }

    pub(crate) fn read_source_authorization(
        &self,
        scope: &PerceptionScope,
        source: &PerceptionSourceKey,
    ) -> Result<Option<PerceptionSourceAuthorizationV1>> {
        let key = perception_source_fence_key(
            &scope.memory_space_id,
            &scope.subject_id,
            scope.relationship_id.as_deref(),
            source,
        )?;
        let Some(value) = self
            .storage
            .get_json(PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE, &key)?
        else {
            return Ok(None);
        };
        let auth: PerceptionSourceAuthorizationV1 =
            bm_core::compact_runtime::json::from_value(value)
                .map_err(|error| invalid(error.to_string()))?;
        auth.validate_contract()?;
        if auth.key()? != key {
            return Err(invalid("source authorization key differs from owner"));
        }
        Ok(Some(auth))
    }

    pub(crate) fn read_source_retention_ban(
        &self,
        scope: &PerceptionScope,
        source: &PerceptionSourceKey,
    ) -> Result<Option<PerceptionSourceRetentionBanV1>> {
        let key = perception_source_fence_key(
            &scope.memory_space_id,
            &scope.subject_id,
            scope.relationship_id.as_deref(),
            source,
        )?;
        let Some(value) = self
            .storage
            .get_json(PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE, &key)?
        else {
            return Ok(None);
        };
        let ban: PerceptionSourceRetentionBanV1 = bm_core::compact_runtime::json::from_value(value)
            .map_err(|error| invalid(error.to_string()))?;
        ban.validate_contract()?;
        if ban.key()? != key {
            return Err(invalid("source retention ban key differs from owner"));
        }
        Ok(Some(ban))
    }

    pub(crate) fn assert_episode_replay_allowed(
        &self,
        source: &PerceptionEpisodeSourceRef,
    ) -> Result<PerceptionEpisodeEvidenceV1> {
        let mut out = None;
        self.storage.with_snapshot(|snap| {
            out = Some(assert_episode_replay_allowed_in_snapshot(snap, source)?);
            Ok(())
        })?;
        out.ok_or_else(|| invalid("replayed episode is absent"))
    }

    pub(crate) fn assert_source_authorized(
        &self,
        scope: &PerceptionScope,
        source: &PerceptionSourceKey,
        source_kind: PerceptionSourceKind,
        revoke_epoch: u64,
        authorization_generation: u64,
        requested_retention: PerceptionRetentionCeiling,
    ) -> Result<()> {
        let max_entries = self.storage.capacity().kv_max_entries;
        self.storage.with_snapshot(|snap| {
            let key = perception_source_fence_key(
                &scope.memory_space_id,
                &scope.subject_id,
                scope.relationship_id.as_deref(),
                source,
            )?;
            let auth_val = snap
                .get_json(PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE, &key)?
                .ok_or_else(|| invalid("perception source has no durable authorization"))?;
            let auth: PerceptionSourceAuthorizationV1 =
                bm_core::compact_runtime::json::from_value(auth_val)
                    .map_err(|error| invalid(error.to_string()))?;
            auth.validate_contract()?;
            if auth.key()? != key {
                return Err(invalid("source authorization key differs from owner"));
            }
            let policy_pre = policy_manifest_precondition_in_snapshot(
                snap,
                &scope.memory_space_id,
                max_entries,
            )?;
            let policy_snap = policy_snapshot_from_precondition(&policy_pre)?;
            let ban_exceeded =
                match snap.get_json(PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE, &key)? {
                    Some(bv) => {
                        let ban: PerceptionSourceRetentionBanV1 =
                            bm_core::compact_runtime::json::from_value(bv)
                                .map_err(|error| invalid(error.to_string()))?;
                        ban.validate_contract()?;
                        if ban.key()? != key {
                            return Err(invalid("source retention ban key differs from owner"));
                        }
                        requested_retention > ban.retention_ceiling
                    }
                    None => false,
                };
            if auth.source != *source
                || auth.source_kind != source_kind
                || auth.revoke_epoch != revoke_epoch
                || auth.authorization_generation != authorization_generation
                || requested_retention > auth.retention_ceiling
                || (requested_retention.permits_durable_semantic() && !auth.user_consent_attested)
                || (auth.policy_manifest_revision, auth.policy_manifest_digest) != policy_snap
                || ban_exceeded
            {
                return Err(invalid(
                    "perception source authorization does not permit use",
                ));
            }
            if let Some(fv) = snap.get_json(PERCEPTION_SOURCE_FENCE_NAMESPACE, &key)? {
                let fence: PerceptionSourceFenceV1 = bm_core::compact_runtime::json::from_value(fv)
                    .map_err(|error| invalid(error.to_string()))?;
                fence.validate_contract()?;
                if fence.key()? != key {
                    return Err(invalid("source fence key differs from owner"));
                }
                if (source.source_generation, revoke_epoch) <= fence.revoked_tuple() {
                    return Err(invalid(
                        "perception source generation was durably withdrawn",
                    ));
                }
            }
            Ok(())
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn register_source_authorization(
        &self,
        scope: &PerceptionScope,
        source: &PerceptionSourceKey,
        source_kind: PerceptionSourceKind,
        revoke_epoch: u64,
        authorization_generation: u64,
        retention_ceiling: PerceptionRetentionCeiling,
        consent_attested: bool,
        event_scope: StoreEventScope,
        transaction_id: String,
        now_secs: u64,
    ) -> Result<Option<WriteCommitReport>> {
        if event_scope.memory_space_id != scope.memory_space_id
            || event_scope.subject_id != scope.subject_id
        {
            return Err(invalid("source authorization event scope mismatch"));
        }
        let max_entries = self.storage.capacity().kv_max_entries;
        let mut batch_opt = None;
        self.storage.with_snapshot(|snap| {
            let fence_key = perception_source_fence_key(
                &scope.memory_space_id,
                &scope.subject_id,
                scope.relationship_id.as_deref(),
                source,
            )?;
            if let Some(fv) = snap.get_json(PERCEPTION_SOURCE_FENCE_NAMESPACE, &fence_key)? {
                let fence: PerceptionSourceFenceV1 = bm_core::compact_runtime::json::from_value(fv)
                    .map_err(|error| invalid(error.to_string()))?;
                fence.validate_contract()?;
                if (source.source_generation, revoke_epoch) <= fence.revoked_tuple() {
                    return Err(invalid(
                        "perception source generation was durably withdrawn",
                    ));
                }
            }
            if let Some(bv) =
                snap.get_json(PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE, &fence_key)?
            {
                let ban: PerceptionSourceRetentionBanV1 =
                    bm_core::compact_runtime::json::from_value(bv)
                        .map_err(|error| invalid(error.to_string()))?;
                ban.validate_contract()?;
                if retention_ceiling > ban.retention_ceiling {
                    return Err(invalid("source registration exceeds durable retention ban"));
                }
            }
            if retention_ceiling.permits_durable_semantic()
                && broad_visual_retention_blocked_in_snapshot(
                    snap,
                    &scope.memory_space_id,
                    &scope.subject_id,
                    now_secs,
                    max_entries,
                )?
            {
                return Err(invalid(
                    "broad memory prohibition denies durable visual retention",
                ));
            }
            let policy_pre = policy_manifest_precondition_in_snapshot(
                snap,
                &scope.memory_space_id,
                max_entries,
            )?;
            let (policy_manifest_revision, policy_manifest_digest) =
                policy_snapshot_from_precondition(&policy_pre)?;
            let next = PerceptionSourceAuthorizationV1 {
                schema_version: PERCEPTION_EPISODE_SCHEMA_VERSION,
                memory_space_id: scope.memory_space_id.clone(),
                subject_id: scope.subject_id.clone(),
                relationship_id: scope.relationship_id.clone(),
                source: source.clone(),
                source_kind,
                revoke_epoch,
                authorization_generation,
                retention_ceiling,
                user_consent_attested: consent_attested,
                policy_manifest_revision,
                policy_manifest_digest,
                updated_at_unix_secs: now_secs,
            };
            next.validate_contract()?;
            let key = next.key()?;
            let old_value = snap.get_json(PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE, &key)?;
            if let Some(value) = &old_value {
                let old: PerceptionSourceAuthorizationV1 =
                    bm_core::compact_runtime::json::from_value_ref(value)
                        .map_err(|error| invalid(error.to_string()))?;
                old.validate_contract()?;
                if old.key()? != key {
                    return Err(invalid("source authorization owner is corrupt"));
                }
                if next.tuple() < old.tuple()
                    || authorization_generation < old.authorization_generation
                {
                    return Err(invalid("source authorization generation moved backward"));
                }
                if next.tuple() == old.tuple()
                    && authorization_generation == old.authorization_generation
                {
                    if next.source_kind != old.source_kind
                        || next.retention_ceiling != old.retention_ceiling
                        || next.user_consent_attested != old.user_consent_attested
                    {
                        return Err(invalid(
                            "source authorization changed without new generation",
                        ));
                    }
                    return Ok(());
                }
            }
            let pre = match old_value {
                Some(expected) => Precondition::JsonExact {
                    namespace: PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE.into(),
                    key: key.clone(),
                    expected,
                },
                None => Precondition::JsonAbsent {
                    namespace: PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE.into(),
                    key: key.clone(),
                },
            };
            let mut batch = WriteBatch::new(transaction_id.clone())
                .with_expected_generation(snap.generation()?)
                .with_precondition(pre)
                .with_precondition(policy_pre)
                .with_mutation(Mutation::PutJson {
                    namespace: PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE.into(),
                    key: key.clone(),
                    value: bm_core::compact_runtime::json::to_value(next)
                        .map_err(|error| invalid(error.to_string()))?,
                });
            batch.mutations.push(Mutation::AppendEvent(make_event(
                &transaction_id,
                "authorize",
                MemoryStoreEventKind::MemoryControl,
                &event_scope,
                PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE,
                &key,
                now_secs,
            )));
            batch_opt = Some(batch);
            Ok(())
        })?;
        match batch_opt {
            Some(batch) => self.storage.commit(batch).map(Some),
            None => Ok(None),
        }
    }

    pub(crate) fn plan_source_retention_ban_for_withdrawal(
        &self,
        sources: &[PerceptionEpisodeSourceRef],
        retention_ceiling: PerceptionRetentionCeiling,
        now_secs: u64,
    ) -> Result<(Vec<Mutation>, Vec<Precondition>)> {
        if retention_ceiling.permits_durable_semantic() || now_secs == 0 {
            return Err(invalid("source ban must prohibit durable memory"));
        }
        let mut identities = BTreeMap::<String, PerceptionEpisodeSourceRef>::new();
        for source in sources {
            source.validate_contract()?;
            let key = perception_source_fence_key(
                &source.memory_space_id,
                &source.subject_id,
                source.relationship_id.as_deref(),
                &source.source,
            )?;
            identities.entry(key).or_insert_with(|| source.clone());
        }
        self.storage.with_snapshot(|snap| {
            let mut mutations = Vec::new();
            let mut preconditions = Vec::new();
            for (key, source) in identities {
                let old_value = snap.get_json(PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE, &key)?;
                let old = old_value
                    .as_ref()
                    .map(|value| {
                        bm_core::compact_runtime::json::from_value_ref::<
                            PerceptionSourceRetentionBanV1,
                        >(value)
                    })
                    .transpose()
                    .map_err(|error| invalid(error.to_string()))?;
                if let Some(old) = &old {
                    old.validate_contract()?;
                    if old.key()? != key || retention_ceiling > old.retention_ceiling {
                        return Err(invalid("source ban cannot be loosened"));
                    }
                }
                let ban = PerceptionSourceRetentionBanV1 {
                    subject_incarnation: source.source.subject_incarnation,
                    schema_version: PERCEPTION_EPISODE_SCHEMA_VERSION,
                    memory_space_id: source.memory_space_id.clone(),
                    subject_id: source.subject_id.clone(),
                    relationship_id: source.relationship_id.clone(),
                    host_id: source.source.host_id.clone(),
                    device_id: source.source.device_id.clone(),
                    source_id: source.source.source_id.clone(),
                    policy_revision: old.as_ref().map_or(1, |old| old.policy_revision + 1),
                    retention_ceiling,
                    updated_at_unix_secs: old
                        .as_ref()
                        .map_or(now_secs, |old| now_secs.max(old.updated_at_unix_secs)),
                };
                ban.validate_contract()?;
                preconditions.push(match old_value {
                    Some(expected) => Precondition::JsonExact {
                        namespace: PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE.into(),
                        key: key.clone(),
                        expected,
                    },
                    None => Precondition::JsonAbsent {
                        namespace: PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE.into(),
                        key: key.clone(),
                    },
                });
                mutations.push(Mutation::PutJson {
                    namespace: PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE.into(),
                    key,
                    value: bm_core::compact_runtime::json::to_value(ban)
                        .map_err(|error| invalid(error.to_string()))?,
                });
            }
            Ok((mutations, preconditions))
        })
    }

    pub(crate) fn plan_source_authorization_downgrade(
        &self,
        source: &PerceptionEpisodeSourceRef,
        retention_ceiling: PerceptionRetentionCeiling,
        now_secs: u64,
    ) -> Result<(Vec<Mutation>, Vec<Precondition>)> {
        if retention_ceiling.permits_durable_semantic() || now_secs == 0 {
            return Err(invalid("source authorization downgrade is not restrictive"));
        }
        source.validate_contract()?;
        let key = perception_source_fence_key(
            &source.memory_space_id,
            &source.subject_id,
            source.relationship_id.as_deref(),
            &source.source,
        )?;
        let value = self
            .storage
            .get_json(PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE, &key)?
            .ok_or_else(|| invalid("source authorization downgrade lacks prior owner"))?;
        let old: PerceptionSourceAuthorizationV1 =
            bm_core::compact_runtime::json::from_value_ref(&value)
                .map_err(|error| invalid(error.to_string()))?;
        old.validate_contract()?;
        if old.key()? != key || retention_ceiling > old.retention_ceiling {
            return Err(invalid(
                "source authorization downgrade cannot loosen ceiling",
            ));
        }
        let mut next = old.clone();
        next.authorization_generation = next
            .authorization_generation
            .checked_add(1)
            .ok_or_else(|| invalid("authorization generation overflow"))?;
        next.retention_ceiling = retention_ceiling;
        next.updated_at_unix_secs = now_secs.max(old.updated_at_unix_secs);
        next.validate_contract()?;
        Ok((
            vec![Mutation::PutJson {
                namespace: PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE.into(),
                key: key.clone(),
                value: bm_core::compact_runtime::json::to_value(next)
                    .map_err(|error| invalid(error.to_string()))?,
            }],
            vec![Precondition::JsonExact {
                namespace: PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE.into(),
                key,
                expected: value,
            }],
        ))
    }
}
