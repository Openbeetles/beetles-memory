//! Monotonic source state transition validators for incremental perception transactions.

use std::collections::{BTreeMap, BTreeSet};

use bm_core::{Error, Result};
use serde_json::Value;

use crate::storage::backend::StorageSnapshot;
use crate::storage::types::{Mutation, StoreEventScope, WriteBatch};

use super::authorization::{
    broad_visual_retention_blocked_with_reader, policy_manifest_precondition_with_reader,
    policy_snapshot_from_precondition,
};
use super::episode_contract::perception_source_fence_key;
use super::types::{
    PerceptionEpisodeEvidenceV1, PerceptionSourceAuthorizationV1, PerceptionSourceEpisodeCountV1,
    PerceptionSourceFenceV1, PerceptionSourceRetentionBanV1, PerceptionTurnTaintV1,
};
use super::{
    invalid, PERCEPTION_EPISODE_NAMESPACE, PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE,
    PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE, PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE,
    PERCEPTION_SOURCE_FENCE_NAMESPACE, PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE,
    PERCEPTION_TURN_TAINT_NAMESPACE,
};

pub(super) fn check_pre_decode_guards(
    snap: &dyn StorageSnapshot,
    batch: &WriteBatch,
) -> Result<()> {
    let mut tombstone_puts = BTreeSet::new();
    for m in &batch.mutations {
        match m {
            Mutation::PutJson { namespace, key, .. }
                if namespace == PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE =>
            {
                tombstone_puts.insert(key.as_str());
            }
            Mutation::DeleteJson { namespace, .. }
            | Mutation::DeleteJsonIfPresent { namespace, .. } => match namespace.as_str() {
                PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE => {
                    return Err(invalid("perception episode tombstone cannot be deleted"));
                }
                PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE
                | PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE => {
                    return Err(invalid("perception source count or ban cannot be deleted"));
                }
                PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE => {
                    return Err(invalid("source authorization cannot be deleted"));
                }
                PERCEPTION_SOURCE_FENCE_NAMESPACE => {
                    return Err(invalid("perception source fence cannot be deleted"));
                }
                PERCEPTION_TURN_TAINT_NAMESPACE => {
                    return Err(invalid("perception turn taint cannot be deleted"));
                }
                _ => {}
            },
            _ => {}
        }
    }
    for m in &batch.mutations {
        match m {
            Mutation::PutJson { namespace, key, .. }
                if namespace == PERCEPTION_EPISODE_NAMESPACE =>
            {
                if snap.get_json(namespace, key)?.is_some() {
                    return Err(Error::conflict_code(
                        "perception_episode_immutable",
                        "perception episodes are immutable and cannot be overwritten",
                    ));
                }
            }
            Mutation::DeleteJson { namespace, key }
            | Mutation::DeleteJsonIfPresent { namespace, key }
                if namespace == PERCEPTION_EPISODE_NAMESPACE =>
            {
                if snap.get_json(namespace, key)?.is_some()
                    && !tombstone_puts.contains(key.as_str())
                {
                    return Err(Error::config_code(
                        "perception_episode_tombstone_required",
                        "deleting a perception episode requires a matching tombstone in the same batch",
                    ));
                }
            }
            _ => {}
        }
    }
    Ok(())
}

pub(super) fn policy_snapshot_from_map(
    json: &BTreeMap<(String, String), Value>,
    memory_space_id: &str,
    max_entries: usize,
) -> Result<(u64, Option<String>)> {
    let pre =
        policy_manifest_precondition_with_reader(memory_space_id, max_entries, &mut |ns, k| {
            Ok(json.get(&(ns.to_string(), k.to_string())).cloned())
        })?;
    policy_snapshot_from_precondition(&pre)
}

pub(super) fn broad_blocked_in_map(
    json: &BTreeMap<(String, String), Value>,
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
        &mut |ns, k| Ok(json.get(&(ns.to_string(), k.to_string())).cloned()),
    )
}

pub(super) fn collect_perception_episode_deltas(
    batch: &WriteBatch,
    before: &BTreeMap<(String, String), Value>,
) -> Result<BTreeMap<String, i128>> {
    let mut deltas = BTreeMap::<String, i128>::new();
    for m in &batch.mutations {
        let (ep, delta) = match m {
            Mutation::PutJson {
                namespace, value, ..
            } if namespace == PERCEPTION_EPISODE_NAMESPACE => (
                bm_core::compact_runtime::json::from_value_ref::<PerceptionEpisodeEvidenceV1>(
                    value,
                )
                .map_err(|e| invalid(e.to_string()))?,
                1_i128,
            ),
            Mutation::DeleteJson { namespace, key }
            | Mutation::DeleteJsonIfPresent { namespace, key }
                if namespace == PERCEPTION_EPISODE_NAMESPACE =>
            {
                let Some(v) = before.get(&(PERCEPTION_EPISODE_NAMESPACE.into(), key.clone()))
                else {
                    if matches!(m, Mutation::DeleteJsonIfPresent { .. }) {
                        continue;
                    }
                    return Err(invalid("episode count delete lacks before-image"));
                };
                (
                    bm_core::compact_runtime::json::from_value_ref::<PerceptionEpisodeEvidenceV1>(
                        v,
                    )
                    .map_err(|e| invalid(e.to_string()))?,
                    -1_i128,
                )
            }
            _ => continue,
        };
        ep.validate_contract()?;
        let fk = perception_source_fence_key(
            &ep.memory_space_id,
            &ep.subject_id,
            ep.relationship_id.as_deref(),
            &ep.source,
        )?;
        *deltas.entry(fk).or_default() += delta;
    }
    Ok(deltas)
}

pub(super) fn validate_source_state_mutations(
    scope: &StoreEventScope,
    batch: &WriteBatch,
    before: &BTreeMap<(String, String), Value>,
    after: &BTreeMap<(String, String), Value>,
    episode_deltas: &BTreeMap<String, i128>,
    max_entries: usize,
) -> Result<()> {
    let mut count_puts = BTreeSet::new();
    for m in &batch.mutations {
        let Mutation::PutJson { namespace, key, .. } = m else {
            continue;
        };
        match namespace.as_str() {
            PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE => {
                validate_count_put(scope, before, after, key, episode_deltas, &mut count_puts)?;
            }
            PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE => {
                validate_ban_put(scope, before, after, key)?;
            }
            PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE => {
                validate_auth_put(scope, before, after, key, max_entries)?;
            }
            PERCEPTION_SOURCE_FENCE_NAMESPACE => {
                validate_fence_put(scope, before, after, key)?;
            }
            PERCEPTION_TURN_TAINT_NAMESPACE => {
                validate_taint_put(scope, before, after, key)?;
            }
            _ => {}
        }
    }
    if count_puts != episode_deltas.keys().cloned().collect() {
        return Err(invalid("episode transaction lacks identity count CAS"));
    }
    Ok(())
}

fn validate_count_put(
    scope: &StoreEventScope,
    before: &BTreeMap<(String, String), Value>,
    after: &BTreeMap<(String, String), Value>,
    key: &str,
    episode_deltas: &BTreeMap<String, i128>,
    count_puts: &mut BTreeSet<String>,
) -> Result<()> {
    if !count_puts.insert(key.to_string()) {
        return Err(invalid("source episode count is mutated twice"));
    }
    let delta = episode_deltas
        .get(key)
        .ok_or_else(|| invalid("source episode count changed without episodes"))?;
    let val = after
        .get(&(PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE.into(), key.into()))
        .ok_or_else(|| invalid("episode count post-image is absent"))?;
    let count: PerceptionSourceEpisodeCountV1 =
        bm_core::compact_runtime::json::from_value_ref(val).map_err(|e| invalid(e.to_string()))?;
    count.validate_contract()?;
    let old = before
        .get(&(PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE.into(), key.into()))
        .map(bm_core::compact_runtime::json::from_value_ref::<PerceptionSourceEpisodeCountV1>)
        .transpose()
        .map_err(|e| invalid(e.to_string()))?;
    if count.key()? != key
        || count.memory_space_id != scope.memory_space_id
        || count.subject_id != scope.subject_id
        || count.revision != old.as_ref().map_or(1, |o| o.revision + 1)
        || i128::from(count.active_count)
            != old.as_ref().map_or(0, |o| i128::from(o.active_count)) + delta
    {
        return Err(invalid("source episode count does not match exact delta"));
    }
    Ok(())
}

fn validate_ban_put(
    scope: &StoreEventScope,
    before: &BTreeMap<(String, String), Value>,
    after: &BTreeMap<(String, String), Value>,
    key: &str,
) -> Result<()> {
    let val = after
        .get(&(PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE.into(), key.into()))
        .ok_or_else(|| invalid("source ban post-image is absent"))?;
    let ban: PerceptionSourceRetentionBanV1 =
        bm_core::compact_runtime::json::from_value_ref(val).map_err(|e| invalid(e.to_string()))?;
    ban.validate_contract()?;
    let old = before
        .get(&(PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE.into(), key.into()))
        .map(bm_core::compact_runtime::json::from_value_ref::<PerceptionSourceRetentionBanV1>)
        .transpose()
        .map_err(|e| invalid(e.to_string()))?;
    if let Some(prev) = &old {
        prev.validate_contract()?;
        if prev.key()? != key {
            return Err(invalid("prior source ban key mismatch"));
        }
    }
    let remaining = after
        .get(&(PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE.into(), key.into()))
        .map(bm_core::compact_runtime::json::from_value_ref::<PerceptionSourceEpisodeCountV1>)
        .transpose()
        .map_err(|e| invalid(e.to_string()))?;
    if ban.key()? != key
        || ban.memory_space_id != scope.memory_space_id
        || ban.subject_id != scope.subject_id
        || remaining.as_ref().is_some_and(|c| c.active_count != 0)
        || ban.policy_revision != old.as_ref().map_or(1, |o| o.policy_revision + 1)
        || old.as_ref().is_some_and(|o| {
            ban.retention_ceiling > o.retention_ceiling
                || ban.updated_at_unix_secs < o.updated_at_unix_secs
        })
    {
        return Err(invalid("source ban lacks closed zero-episode post-image"));
    }
    if let Some(av) = after.get(&(PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE.into(), key.into())) {
        let auth: PerceptionSourceAuthorizationV1 =
            bm_core::compact_runtime::json::from_value_ref(av)
                .map_err(|e| invalid(e.to_string()))?;
        auth.validate_contract()?;
        if auth.key()? != key || auth.retention_ceiling > ban.retention_ceiling {
            return Err(invalid("snapshot live authorization exceeds source ban"));
        }
    }
    Ok(())
}

fn validate_auth_put(
    scope: &StoreEventScope,
    before: &BTreeMap<(String, String), Value>,
    after: &BTreeMap<(String, String), Value>,
    key: &str,
    max_entries: usize,
) -> Result<()> {
    let val = after
        .get(&(PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE.into(), key.into()))
        .ok_or_else(|| invalid("source authorization post-image is absent"))?;
    let auth: PerceptionSourceAuthorizationV1 =
        bm_core::compact_runtime::json::from_value_ref(val).map_err(|e| invalid(e.to_string()))?;
    auth.validate_contract()?;
    let old_auth = before
        .get(&(PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE.into(), key.into()))
        .map(bm_core::compact_runtime::json::from_value_ref::<PerceptionSourceAuthorizationV1>)
        .transpose()
        .map_err(|e| invalid(e.to_string()))?;
    let restrictive_same = old_auth.as_ref().is_some_and(|o| {
        auth.tuple() == o.tuple()
            && auth.retention_ceiling <= o.retention_ceiling
            && !auth.retention_ceiling.permits_durable_semantic()
    });
    let policy_bound = if restrictive_same {
        old_auth.as_ref().is_some_and(|o| {
            auth.policy_manifest_revision == o.policy_manifest_revision
                && auth.policy_manifest_digest == o.policy_manifest_digest
        })
    } else {
        (
            auth.policy_manifest_revision,
            auth.policy_manifest_digest.clone(),
        ) == policy_snapshot_from_map(after, &auth.memory_space_id, max_entries)?
    };
    if auth.key()? != key
        || auth.memory_space_id != scope.memory_space_id
        || auth.subject_id != scope.subject_id
        || !policy_bound
    {
        return Err(invalid("source authorization scope or policy mismatch"));
    }
    if auth.retention_ceiling.permits_durable_semantic()
        && broad_blocked_in_map(
            after,
            &auth.memory_space_id,
            &auth.subject_id,
            auth.updated_at_unix_secs,
            max_entries,
        )?
    {
        return Err(invalid("broad memory prohibition denies source retention"));
    }
    if let Some(bv) = after.get(&(PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE.into(), key.into())) {
        let ban: PerceptionSourceRetentionBanV1 =
            bm_core::compact_runtime::json::from_value_ref(bv)
                .map_err(|e| invalid(e.to_string()))?;
        ban.validate_contract()?;
        if ban.key()? != key || auth.retention_ceiling > ban.retention_ceiling {
            return Err(invalid("source authorization exceeds durable ban"));
        }
    }
    if let Some(old) = old_auth {
        old.validate_contract()?;
        if old.key()? != key
            || auth.tuple() < old.tuple()
            || auth.authorization_generation <= old.authorization_generation
        {
            return Err(invalid("source authorization cannot move backward"));
        }
    }
    if let Some(fv) = after.get(&(PERCEPTION_SOURCE_FENCE_NAMESPACE.into(), key.into())) {
        let fence: PerceptionSourceFenceV1 = bm_core::compact_runtime::json::from_value_ref(fv)
            .map_err(|e| invalid(e.to_string()))?;
        fence.validate_contract()?;
        if fence.key()? != key
            || (auth.tuple() <= fence.revoked_tuple()
                && auth.retention_ceiling.permits_durable_semantic())
        {
            return Err(invalid("source authorization is already withdrawn"));
        }
    }
    Ok(())
}

fn validate_fence_put(
    scope: &StoreEventScope,
    before: &BTreeMap<(String, String), Value>,
    after: &BTreeMap<(String, String), Value>,
    key: &str,
) -> Result<()> {
    let val = after
        .get(&(PERCEPTION_SOURCE_FENCE_NAMESPACE.into(), key.into()))
        .ok_or_else(|| invalid("source fence post-image is absent"))?;
    let fence: PerceptionSourceFenceV1 =
        bm_core::compact_runtime::json::from_value_ref(val).map_err(|e| invalid(e.to_string()))?;
    fence.validate_contract()?;
    if fence.key()? != key
        || fence.memory_space_id != scope.memory_space_id
        || fence.subject_id != scope.subject_id
    {
        return Err(invalid("source fence owner or scope mismatch"));
    }
    if let Some(ov) = before.get(&(PERCEPTION_SOURCE_FENCE_NAMESPACE.into(), key.into())) {
        let old: PerceptionSourceFenceV1 = bm_core::compact_runtime::json::from_value_ref(ov)
            .map_err(|e| invalid(e.to_string()))?;
        old.validate_contract()?;
        if old.key()? != key
            || fence.revoked_tuple() < old.revoked_tuple()
            || fence.permission_tuple() < old.permission_tuple()
            || (fence.revoked_tuple() == old.revoked_tuple()
                && fence.permission_tuple() == old.permission_tuple())
            || fence.updated_at_unix_secs < old.updated_at_unix_secs
        {
            return Err(invalid("source fence cannot move backward or be rewritten"));
        }
    }
    Ok(())
}

fn validate_taint_put(
    scope: &StoreEventScope,
    before: &BTreeMap<(String, String), Value>,
    after: &BTreeMap<(String, String), Value>,
    key: &str,
) -> Result<()> {
    let val = after
        .get(&(PERCEPTION_TURN_TAINT_NAMESPACE.into(), key.into()))
        .ok_or_else(|| invalid("perception turn taint post-image is absent"))?;
    let taint: PerceptionTurnTaintV1 =
        bm_core::compact_runtime::json::from_value_ref(val).map_err(|e| invalid(e.to_string()))?;
    taint.validate_contract()?;
    if taint.key()? != key
        || taint.memory_space_id != scope.memory_space_id
        || taint.subject_id != scope.subject_id
    {
        return Err(invalid("perception turn taint scope mismatch"));
    }
    if let Some(ov) = before.get(&(PERCEPTION_TURN_TAINT_NAMESPACE.into(), key.into())) {
        let old: PerceptionTurnTaintV1 = bm_core::compact_runtime::json::from_value_ref(ov)
            .map_err(|e| invalid(e.to_string()))?;
        old.validate_contract()?;
        if old.first_seen_at_unix_secs != taint.first_seen_at_unix_secs
            || old.updated_at_unix_secs > taint.updated_at_unix_secs
            || old.retention_ceiling < taint.retention_ceiling
            || !old
                .source_commitments
                .iter()
                .all(|s| taint.source_commitments.contains(s))
        {
            return Err(invalid(
                "perception turn taint cannot loosen or lose sources",
            ));
        }
    }
    Ok(())
}
