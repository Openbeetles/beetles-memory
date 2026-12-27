//! Durable monotone source fence reads, assertions, and advancement planning.

use std::collections::BTreeMap;

use bm_core::memory::{PerceptionEpisodeSourceRef, PerceptionScope, PerceptionSourceKey};
use bm_core::Result;

use serde_json::Value;

use crate::storage::backend::StorageSnapshot;
use crate::storage::types::{
    MemoryStoreEventKind, Mutation, Precondition, StoreEventScope, WriteBatch, WriteCommitReport,
};

use super::authorization::{
    broad_visual_retention_blocked_in_snapshot, policy_manifest_precondition_in_snapshot,
    policy_snapshot_from_precondition,
};
use super::episode_contract::perception_source_fence_key;
use super::types::{
    PerceptionEpisodeEvidenceV1, PerceptionHistoricalAuthorizationV1,
    PerceptionSourceAuthorizationV1, PerceptionSourceFenceV1, PerceptionSourceRetentionBanV1,
};
use super::{
    invalid, make_event, merge_preconditions, PerceptionStore,
    PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE, PERCEPTION_SOURCE_FENCE_NAMESPACE,
    PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE,
};

/// Full single-snapshot admission check for a new perception episode.
pub(crate) fn admit_new_episode_in_snapshot(
    snap: &dyn StorageSnapshot,
    episode: &PerceptionEpisodeEvidenceV1,
    max_entries: usize,
    preconditions: &mut Vec<Precondition>,
) -> Result<PerceptionHistoricalAuthorizationV1> {
    let identity = perception_source_fence_key(
        &episode.memory_space_id,
        &episode.subject_id,
        episode.relationship_id.as_deref(),
        &episode.source,
    )?;
    let fence_pre = match snap.get_json(PERCEPTION_SOURCE_FENCE_NAMESPACE, &identity)? {
        Some(fv) => {
            let fence: PerceptionSourceFenceV1 =
                bm_core::compact_runtime::json::from_value_ref(&fv)
                    .map_err(|error| invalid(error.to_string()))?;
            fence.validate_contract()?;
            if fence.key()? != identity
                || (episode.source.source_generation, episode.revoke_epoch) <= fence.revoked_tuple()
            {
                return Err(invalid("episode source generation was durably withdrawn"));
            }
            Precondition::JsonExact {
                namespace: PERCEPTION_SOURCE_FENCE_NAMESPACE.into(),
                key: identity.clone(),
                expected: fv,
            }
        }
        None => Precondition::JsonAbsent {
            namespace: PERCEPTION_SOURCE_FENCE_NAMESPACE.into(),
            key: identity.clone(),
        },
    };
    let ban_pre = match snap.get_json(PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE, &identity)? {
        Some(bv) => {
            let ban: PerceptionSourceRetentionBanV1 =
                bm_core::compact_runtime::json::from_value_ref(&bv)
                    .map_err(|error| invalid(error.to_string()))?;
            ban.validate_contract()?;
            if ban.key()? != identity || episode.retention_ceiling > ban.retention_ceiling {
                return Err(invalid("episode exceeds source identity retention ban"));
            }
            Precondition::JsonExact {
                namespace: PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE.into(),
                key: identity.clone(),
                expected: bv,
            }
        }
        None => Precondition::JsonAbsent {
            namespace: PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE.into(),
            key: identity.clone(),
        },
    };
    let auth_value: Value = snap
        .get_json(PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE, &identity)?
        .ok_or_else(|| invalid("episode source lacks durable authorization"))?;
    let active: PerceptionSourceAuthorizationV1 =
        bm_core::compact_runtime::json::from_value_ref(&auth_value)
            .map_err(|error| invalid(error.to_string()))?;
    active.validate_contract()?;
    if active.key()? != identity {
        return Err(invalid("source authorization key differs from owner"));
    }
    let historical =
        super::archive_and_verify::project_perception_historical_authorization(episode, &active)?;
    let policy_pre =
        policy_manifest_precondition_in_snapshot(snap, &episode.memory_space_id, max_entries)?;
    if (
        active.policy_manifest_revision,
        active.policy_manifest_digest,
    ) != policy_snapshot_from_precondition(&policy_pre)?
    {
        return Err(invalid("episode source authorization policy is stale"));
    }
    if broad_visual_retention_blocked_in_snapshot(
        snap,
        &episode.memory_space_id,
        &episode.subject_id,
        active.updated_at_unix_secs,
        max_entries,
    )? {
        return Err(invalid("broad memory prohibition denies source retention"));
    }
    merge_preconditions(
        preconditions,
        [
            fence_pre,
            ban_pre,
            Precondition::JsonExact {
                namespace: PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE.into(),
                key: identity,
                expected: auth_value,
            },
            policy_pre,
        ],
    )?;
    Ok(historical)
}

pub(crate) fn plan_source_fence_records_in_snapshot(
    snap: &dyn StorageSnapshot,
    candidates: impl IntoIterator<Item = PerceptionSourceFenceV1>,
) -> Result<(Vec<Mutation>, Vec<Precondition>)> {
    let mut by_key = BTreeMap::<String, PerceptionSourceFenceV1>::new();
    for candidate in candidates {
        candidate.validate_contract()?;
        let key = candidate.key()?;
        match by_key.get_mut(&key) {
            Some(existing) => {
                if candidate.revoked_tuple() > existing.revoked_tuple() {
                    existing.revoked_source_generation = candidate.revoked_source_generation;
                    existing.revoked_epoch = candidate.revoked_epoch;
                }
                existing.permission_revoked_through = existing
                    .permission_revoked_through
                    .max(candidate.permission_revoked_through);
                existing.updated_at_unix_secs = existing
                    .updated_at_unix_secs
                    .max(candidate.updated_at_unix_secs);
            }
            None => {
                by_key.insert(key, candidate);
            }
        }
    }
    let mut mutations = Vec::new();
    let mut preconditions = Vec::new();
    for (key, mut candidate) in by_key {
        let prior_value = snap.get_json(PERCEPTION_SOURCE_FENCE_NAMESPACE, &key)?;
        if let Some(value) = &prior_value {
            let prior: PerceptionSourceFenceV1 =
                bm_core::compact_runtime::json::from_value_ref(value)
                    .map_err(|error| invalid(error.to_string()))?;
            prior.validate_contract()?;
            if prior.key()? != key {
                return Err(invalid("source fence owner is corrupt"));
            }
            if candidate.revoked_tuple() < prior.revoked_tuple() {
                candidate.revoked_source_generation = prior.revoked_source_generation;
                candidate.revoked_epoch = prior.revoked_epoch;
            }
            candidate.permission_revoked_through = candidate
                .permission_revoked_through
                .max(prior.permission_revoked_through);
            if candidate.revoked_tuple() == prior.revoked_tuple()
                && candidate.permission_tuple() == prior.permission_tuple()
            {
                continue;
            }
            candidate.updated_at_unix_secs = candidate
                .updated_at_unix_secs
                .max(prior.updated_at_unix_secs);
        }
        preconditions.push(match prior_value {
            Some(expected) => Precondition::JsonExact {
                namespace: PERCEPTION_SOURCE_FENCE_NAMESPACE.into(),
                key: key.clone(),
                expected,
            },
            None => Precondition::JsonAbsent {
                namespace: PERCEPTION_SOURCE_FENCE_NAMESPACE.into(),
                key: key.clone(),
            },
        });
        mutations.push(Mutation::PutJson {
            namespace: PERCEPTION_SOURCE_FENCE_NAMESPACE.into(),
            key,
            value: bm_core::compact_runtime::json::to_value(candidate)
                .map_err(|error| invalid(error.to_string()))?,
        });
    }
    Ok((mutations, preconditions))
}

impl PerceptionStore {
    pub(crate) fn read_source_fence(
        &self,
        scope: &PerceptionScope,
        source: &PerceptionSourceKey,
    ) -> Result<Option<PerceptionSourceFenceV1>> {
        let key = perception_source_fence_key(
            &scope.memory_space_id,
            &scope.subject_id,
            scope.relationship_id.as_deref(),
            source,
        )?;
        let Some(value) = self
            .storage
            .get_json(PERCEPTION_SOURCE_FENCE_NAMESPACE, &key)?
        else {
            return Ok(None);
        };
        let fence: PerceptionSourceFenceV1 = bm_core::compact_runtime::json::from_value(value)
            .map_err(|error| invalid(error.to_string()))?;
        fence.validate_contract()?;
        if fence.key()? != key {
            return Err(invalid("source fence key differs from owner"));
        }
        Ok(Some(fence))
    }

    pub(crate) fn assert_source_live(
        &self,
        scope: &PerceptionScope,
        source: &PerceptionSourceKey,
        revoke_epoch: u64,
    ) -> Result<()> {
        if let Some(fence) = self.read_source_fence(scope, source)? {
            if (source.source_generation, revoke_epoch) <= fence.revoked_tuple() {
                return Err(invalid(
                    "perception source generation was durably withdrawn",
                ));
            }
        }
        Ok(())
    }

    pub(crate) fn plan_source_fence_records(
        &self,
        candidates: impl IntoIterator<Item = PerceptionSourceFenceV1>,
    ) -> Result<(Vec<Mutation>, Vec<Precondition>)> {
        let candidates = candidates.into_iter().collect::<Vec<_>>();
        self.storage
            .with_snapshot(|snap| plan_source_fence_records_in_snapshot(snap, candidates))
    }

    pub(crate) fn plan_source_fence_for_withdrawal(
        &self,
        sources: &[PerceptionEpisodeSourceRef],
        now_secs: u64,
    ) -> Result<(Vec<Mutation>, Vec<Precondition>)> {
        let candidates = sources
            .iter()
            .map(|source| PerceptionSourceFenceV1::from_episode_source(source, now_secs))
            .collect::<Result<Vec<_>>>()?;
        self.plan_source_fence_records(candidates)
    }

    pub(crate) fn advance_source_fence(
        &self,
        scope: &PerceptionScope,
        source: &PerceptionSourceKey,
        revoke_epoch: u64,
        event_scope: StoreEventScope,
        transaction_id: String,
        now_secs: u64,
    ) -> Result<Option<WriteCommitReport>> {
        self.advance_source_fences(
            &[(scope.clone(), source.clone(), revoke_epoch)],
            event_scope,
            transaction_id,
            now_secs,
        )
    }

    pub(crate) fn advance_source_fences(
        &self,
        sources: &[(PerceptionScope, PerceptionSourceKey, u64)],
        event_scope: StoreEventScope,
        transaction_id: String,
        now_secs: u64,
    ) -> Result<Option<WriteCommitReport>> {
        let candidates = sources
            .iter()
            .map(|(scope, source, revoke_epoch)| {
                if event_scope.memory_space_id != scope.memory_space_id
                    || event_scope.subject_id != scope.subject_id
                {
                    return Err(invalid("source fence event scope mismatch"));
                }
                PerceptionSourceFenceV1::from_scope(scope, source, *revoke_epoch, now_secs)
            })
            .collect::<Result<Vec<_>>>()?;
        let batch_opt = self.storage.with_snapshot(|snap| {
            let (mutations, preconditions) =
                plan_source_fence_records_in_snapshot(snap, candidates)?;
            if mutations.is_empty() {
                return Ok(None);
            }
            let mut batch = WriteBatch::new(transaction_id.clone())
                .with_expected_generation(snap.generation()?);
            batch.preconditions = preconditions;
            batch.mutations = mutations;
            batch.mutations.push(Mutation::AppendEvent(make_event(
                &transaction_id,
                "source_withdraw",
                MemoryStoreEventKind::MemoryControl,
                &event_scope,
                PERCEPTION_SOURCE_FENCE_NAMESPACE,
                "batch",
                now_secs,
            )));
            Ok(Some(batch))
        })?;
        match batch_opt {
            Some(batch) => self.storage.commit(batch).map(Some),
            None => Ok(None),
        }
    }
}
