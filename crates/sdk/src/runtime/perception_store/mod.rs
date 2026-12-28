//! Clean perception evidence repository over `MemoryStorage` and `StorageSnapshot`.
//!
//! Zero legacy store imports. Single semantic owners are reused from `soul_store`,
//! `recall_store`, and `storage::schema`.

pub(crate) mod archive_and_verify;
pub(crate) mod authorization;
pub(crate) mod episode_contract;
pub(crate) mod episodes;
pub(crate) mod fences;
pub(crate) mod graph_and_replay;
pub(crate) mod replay_verify;
pub(crate) mod turn_taint;
pub(crate) mod types;
pub(crate) mod withdrawal;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod verifier_tests;

use bm_core::{Error, Result};

use crate::storage::MemoryStorage;

#[allow(unused_imports)]
pub(crate) use crate::runtime::soul_store::read_verify::decode_episode_source_identity;
pub(crate) use crate::storage::schema::PERCEPTION_MEDIA_NAMESPACE;

pub(crate) const PERCEPTION_EPISODE_NAMESPACE: &str = "perception_episodes";
pub(crate) const PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE: &str = "perception_episode_tombstones";
pub(crate) const PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE: &str = "perception_source_dependents";
pub(crate) const PERCEPTION_TURN_TAINT_NAMESPACE: &str = "perception_turn_taints";
pub(crate) const PERCEPTION_SOURCE_FENCE_NAMESPACE: &str = "perception_source_fences";
pub(crate) const PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE: &str =
    "perception_source_authorizations";
pub(crate) const PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE: &str =
    "perception_historical_authorizations";
pub(crate) const PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE: &str =
    "perception_source_retention_bans";
pub(crate) const PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE: &str =
    "perception_source_episode_counts";

pub(crate) const PERCEPTION_EPISODE_SCHEMA_VERSION: u32 = 1;
pub(crate) const MEDIA_KEY_PREFIX: &str = "media:";
pub(crate) const MAX_EPISODE_ID_LEN: usize = 160;
pub(crate) const MAX_OBSERVATION_CHARS: usize = 4096;
pub(crate) const MAX_DURABLE_MEDIA_BYTES: usize = 8 * 1024 * 1024;

pub(crate) const PERCEPTION_JSON_NAMESPACES: [&str; 9] = [
    PERCEPTION_EPISODE_NAMESPACE,
    PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE,
    PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE,
    PERCEPTION_TURN_TAINT_NAMESPACE,
    PERCEPTION_SOURCE_FENCE_NAMESPACE,
    PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE,
    PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE,
    PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE,
    PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE,
];

#[allow(unused_imports)]
pub(crate) use archive_and_verify::{
    project_perception_historical_authorization, project_perception_semantic_archive_doc,
    rebuild_perception_archive_roots, validate_perception_store_image, PerceptionDomainVerifier,
};
#[allow(unused_imports)]
pub(crate) use episode_contract::{
    perception_episode_storage_key, perception_media_storage_key, perception_source_commitment,
    perception_source_fence_key, perception_turn_taint_key, policy_blocks_broad_visual,
};
#[allow(unused_imports)]
pub(crate) use episodes::{scoped_visual_media_owners, PerceptionEpisodeDeletionPlan};
#[allow(unused_imports)]
pub(crate) use graph_and_replay::{
    perception_transaction_dependency_addresses, validate_perception_graph, verify_media_content,
    verify_media_owner, EpisodeDependents,
};
#[allow(unused_imports)]
pub(crate) use replay_verify::validate_transcript_external_visual_inventory;
#[allow(unused_imports)]
pub(crate) use types::{
    PerceptionDeliveryEvidenceV1, PerceptionEpisodeEvidenceV1, PerceptionEpisodeTombstoneV1,
    PerceptionGenerationEpochV1, PerceptionHistoricalAuthorizationV1, PerceptionMediaOwnerRefV1,
    PerceptionSourceAuthorizationV1, PerceptionSourceEpisodeCountV1, PerceptionSourceFenceV1,
    PerceptionSourceRetentionBanV1, PerceptionTurnEpisodeIntakeV1, PerceptionTurnTaintInput,
    PerceptionTurnTaintV1,
};

/// Domain repository for durable perception episodes, authorizations, fences, turn taints,
/// reverse dependent roots, and media blob verification over `MemoryStorage`.
#[derive(Clone)]
pub(crate) struct PerceptionStore {
    storage: MemoryStorage,
}

impl PerceptionStore {
    pub(crate) fn new(storage: MemoryStorage) -> Self {
        Self { storage }
    }

    pub(crate) fn storage(&self) -> &MemoryStorage {
        &self.storage
    }

    pub(crate) fn policy_manifest_precondition(
        &self,
        memory_space_id: &str,
        max_entries: usize,
    ) -> Result<crate::storage::types::Precondition> {
        self.storage.with_snapshot(|snap| {
            authorization::policy_manifest_precondition_in_snapshot(
                snap,
                memory_space_id,
                max_entries,
            )
        })
    }

    pub(crate) fn plan_source_episode_count_delta(
        &self,
        mutations: &[crate::storage::types::Mutation],
    ) -> Result<(
        Vec<crate::storage::types::Mutation>,
        Vec<crate::storage::types::Precondition>,
    )> {
        self.storage.with_snapshot(|snap| {
            authorization::plan_source_episode_count_delta_in_snapshot(snap, mutations)
        })
    }

    pub(crate) fn read_owned_perception_media_blob(&self, key: &str) -> Result<Option<Vec<u8>>> {
        self.storage.get_blob(PERCEPTION_MEDIA_NAMESPACE, key)
    }

    pub(crate) fn compaction_visual_authority(
        &self,
        source: &bm_core::memory::PerceptionEpisodeSourceRef,
        now_secs: u64,
        checks: &mut Vec<crate::storage::types::Precondition>,
    ) -> Result<bool> {
        let max_entries = self.storage.capacity().kv_max_entries;
        self.storage.with_snapshot(|snap| {
            compaction_visual_authority_in_snapshot(snap, source, max_entries, now_secs, checks)
        })
    }
}

pub(crate) fn compaction_visual_authority_in_snapshot(
    snap: &dyn crate::storage::backend::StorageSnapshot,
    source: &bm_core::memory::PerceptionEpisodeSourceRef,
    max_entries: usize,
    now_secs: u64,
    checks: &mut Vec<crate::storage::types::Precondition>,
) -> Result<bool> {
    compaction_visual_authority_with_reader(source, max_entries, now_secs, checks, &mut |ns, k| {
        snap.get_json(ns, k)
    })
}

/// Closure-reader variant of [`compaction_visual_authority_in_snapshot`] so `RecallReadContext`
/// accounts every consulted perception/policy key in its session read budget.
pub(crate) fn compaction_visual_authority_with_reader(
    source: &bm_core::memory::PerceptionEpisodeSourceRef,
    max_entries: usize,
    now_secs: u64,
    checks: &mut Vec<crate::storage::types::Precondition>,
    read_json: &mut dyn FnMut(&str, &str) -> Result<Option<serde_json::Value>>,
) -> Result<bool> {
    let owner = perception_episode_storage_key(
        &source.memory_space_id,
        &source.subject_id,
        &source.source,
        &source.episode_id,
    )?;
    let fence = perception_source_fence_key(
        &source.memory_space_id,
        &source.subject_id,
        source.relationship_id.as_deref(),
        &source.source,
    )?;
    let policy = authorization::policy_manifest_precondition_with_reader(
        &source.memory_space_id,
        max_entries,
        read_json,
    )?;
    if authorization::broad_visual_retention_blocked_with_reader(
        &source.memory_space_id,
        &source.subject_id,
        now_secs,
        max_entries,
        read_json,
    )? {
        return Ok(false);
    }
    let mut proof = Vec::new();
    for (ns, key) in [
        (PERCEPTION_EPISODE_NAMESPACE, owner.as_str()),
        (PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE, owner.as_str()),
        (
            PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE,
            owner.as_str(),
        ),
        (PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE, owner.as_str()),
        (PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE, fence.as_str()),
    ] {
        proof.push(match read_json(ns, key)? {
            Some(expected) => crate::storage::types::Precondition::JsonExact {
                namespace: ns.to_string(),
                key: key.to_string(),
                expected,
            },
            None => crate::storage::types::Precondition::JsonAbsent {
                namespace: ns.to_string(),
                key: key.to_string(),
            },
        });
    }
    if !matches!(
        &proof[0],
        crate::storage::types::Precondition::JsonExact { .. }
    ) || matches!(
        &proof[1],
        crate::storage::types::Precondition::JsonExact { .. }
    ) || matches!(
        &proof[4],
        crate::storage::types::Precondition::JsonExact { .. }
    ) {
        return Ok(false);
    }
    let episode = authorization::assert_episode_replay_allowed_with_reader(source, read_json)?;
    if !episode.retention_ceiling.permits_durable_semantic() || episode.observation.is_none() {
        return Ok(false);
    }
    proof.push(policy);
    merge_preconditions(checks, proof)?;
    Ok(true)
}

pub(crate) fn invalid(message: impl Into<String>) -> Error {
    Error::invalid_input("perception_episode", message)
}

pub(crate) fn require_nonempty(value: &str, name: &str) -> Result<()> {
    if value.trim().is_empty() || value.len() > MAX_EPISODE_ID_LEN {
        return Err(invalid(format!("{name} is empty or over budget")));
    }
    Ok(())
}

pub(crate) fn require_sha256(value: &str, name: &str) -> Result<()> {
    if value.len() != 71
        || !value.starts_with("sha256:")
        || !value[7..].bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return Err(invalid(format!("{name} must be a sha256 digest")));
    }
    Ok(())
}

pub(crate) fn sha256_prefixed(bytes: &[u8]) -> String {
    let digest = crate::storage::backend::sha256_bytes(bytes);
    let mut out = String::with_capacity(71);
    out.push_str("sha256:");
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

pub(crate) fn parse_sha256_prefixed(value: &str, name: &str) -> Result<[u8; 32]> {
    require_sha256(value, name)?;
    let mut out = [0u8; 32];
    let hex = &value[7..];
    for (idx, slot) in out.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&hex[idx * 2..idx * 2 + 2], 16)
            .map_err(|_| invalid(format!("{name} contains invalid hex")))?;
    }
    Ok(out)
}

pub(crate) fn merge_preconditions(
    target: &mut Vec<crate::storage::types::Precondition>,
    incoming: impl IntoIterator<Item = crate::storage::types::Precondition>,
) -> Result<()> {
    crate::runtime::governance_store::digest::merge_preconditions_with_stage(
        target,
        incoming,
        "perception_episode",
    )
}

pub(crate) fn make_event(
    transaction_id: &str,
    suffix: &str,
    kind: crate::storage::types::MemoryStoreEventKind,
    scope: &crate::storage::types::StoreEventScope,
    plane: &str,
    record_key: &str,
    timestamp_unix_secs: u64,
) -> crate::storage::types::MemoryStoreEvent {
    let event_id = format!(
        "evt-{}",
        &sha256_prefixed(format!("{transaction_id}:{suffix}:{record_key}").as_bytes())[7..39]
    );
    crate::storage::types::MemoryStoreEvent::new(event_id, kind, scope.clone(), timestamp_unix_secs)
        .with_plane(plane)
        .with_record_key(record_key)
}
