#![allow(unused_imports)]
use super::*;

/// Media and its typed owner must enter or leave the Store in one transaction.
/// Episodes are immutable; revisions use a new episode id and source lineage.
pub(crate) fn validate_perception_transaction_post_image(
    batch: &StoreMutationBatch,
    before: &BackendTransactionState,
    after: &BackendTransactionState,
) -> Result<()> {
    let episode_deltas = collect_perception_episode_deltas(batch, before)?;
    validate_perception_source_state_mutations(batch, before, after, &episode_deltas)?;
    let mut mutations = collect_perception_graph_mutations(batch)?;
    validate_visual_lineage_mutations(batch, before, after, &mutations)?;
    if mutations.is_empty() {
        return Ok(());
    }
    if !mutations
        .episode_puts
        .is_disjoint(&mutations.episode_deletes)
    {
        return Err(invalid(
            "episode cannot be inserted and deleted in one transaction",
        ));
    }
    if mutations.episode_puts != mutations.historical_puts
        || mutations.episode_deletes != mutations.historical_deletes
    {
        return Err(invalid(
            "episode and historical authorization mutations differ",
        ));
    }
    validate_episode_puts(batch, before, after, &mut mutations)?;
    validate_dependents_root_updates(before, after, &mut mutations)?;
    validate_episode_deletes(batch, before, after, &mut mutations)?;
    if !mutations.media_puts.is_empty()
        || !mutations.media_deletes.is_empty()
        || !mutations.tombstone_puts.is_empty()
        || !mutations.root_puts.is_empty()
        || !mutations.root_deletes.is_empty()
    {
        return Err(invalid("orphan perception media or tombstone mutation"));
    }
    Ok(())
}

#[derive(Default)]
struct PerceptionGraphMutations<'a> {
    episode_puts: BTreeSet<&'a str>,
    episode_deletes: BTreeSet<&'a str>,
    tombstone_puts: BTreeSet<&'a str>,
    root_puts: BTreeSet<&'a str>,
    root_deletes: BTreeSet<&'a str>,
    historical_puts: BTreeSet<&'a str>,
    historical_deletes: BTreeSet<&'a str>,
    media_puts: BTreeSet<&'a str>,
    media_deletes: BTreeSet<&'a str>,
}

impl PerceptionGraphMutations<'_> {
    fn is_empty(&self) -> bool {
        self.episode_puts.is_empty()
            && self.episode_deletes.is_empty()
            && self.tombstone_puts.is_empty()
            && self.root_puts.is_empty()
            && self.root_deletes.is_empty()
            && self.historical_puts.is_empty()
            && self.historical_deletes.is_empty()
            && self.media_puts.is_empty()
            && self.media_deletes.is_empty()
    }

    fn is_source_root_closed(&self, episode_key: &str) -> bool {
        self.root_puts.contains(episode_key)
            || (self.root_deletes.contains(episode_key)
                && self.episode_deletes.contains(episode_key)
                && self.tombstone_puts.contains(episode_key))
    }
}

fn collect_perception_episode_deltas(
    batch: &StoreMutationBatch,
    before: &BackendTransactionState,
) -> Result<BTreeMap<String, i128>> {
    let mut episode_deltas = BTreeMap::<String, i128>::new();
    for mutation in &batch.mutations {
        let (episode, delta) = match mutation {
            StoreMutation::PutJson {
                namespace, value, ..
            } if namespace == PERCEPTION_EPISODE_NAMESPACE => (
                bm_core::compact_runtime::json::from_value::<PerceptionEpisodeEvidenceV1>(
                    value.clone(),
                )
                .map_err(|error| invalid(error.to_string()))?,
                1_i128,
            ),
            StoreMutation::DeleteJson { namespace, key, .. }
                if namespace == PERCEPTION_EPISODE_NAMESPACE =>
            {
                let value = before
                    .json
                    .get(&(PERCEPTION_EPISODE_NAMESPACE.into(), key.clone()))
                    .ok_or_else(|| invalid("episode count delete lacks before-image"))?;
                (
                    bm_core::compact_runtime::json::from_value::<PerceptionEpisodeEvidenceV1>(
                        value.clone(),
                    )
                    .map_err(|error| invalid(error.to_string()))?,
                    -1_i128,
                )
            }
            _ => continue,
        };
        episode.validate_contract()?;
        let key = perception_source_fence_key(
            &episode.memory_space_id,
            &episode.subject_id,
            episode.relationship_id.as_deref(),
            &episode.source,
        )?;
        *episode_deltas.entry(key).or_default() += delta;
    }
    Ok(episode_deltas)
}

fn collect_perception_graph_mutations<'a>(
    batch: &'a StoreMutationBatch,
) -> Result<PerceptionGraphMutations<'a>> {
    let mut mutations = PerceptionGraphMutations::default();
    for mutation in &batch.mutations {
        match mutation {
            StoreMutation::PutJson { namespace, key, .. }
                if namespace == PERCEPTION_EPISODE_NAMESPACE =>
            {
                mutations.episode_puts.insert(key.as_str());
            }
            StoreMutation::DeleteJson { namespace, key, .. }
                if namespace == PERCEPTION_EPISODE_NAMESPACE =>
            {
                mutations.episode_deletes.insert(key.as_str());
            }
            StoreMutation::PutJson { namespace, key, .. }
                if namespace == PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE =>
            {
                mutations.tombstone_puts.insert(key.as_str());
            }
            StoreMutation::DeleteJson { namespace, .. }
                if namespace == PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE =>
            {
                return Err(invalid("episode tombstone cannot be deleted"));
            }
            StoreMutation::PutJson { namespace, key, .. }
                if namespace == PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE =>
            {
                mutations.root_puts.insert(key.as_str());
            }
            StoreMutation::DeleteJson { namespace, key, .. }
                if namespace == PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE =>
            {
                mutations.root_deletes.insert(key.as_str());
            }
            StoreMutation::PutJson { namespace, key, .. }
                if namespace == PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE =>
            {
                mutations.historical_puts.insert(key.as_str());
            }
            StoreMutation::DeleteJson { namespace, key, .. }
                if namespace == PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE =>
            {
                mutations.historical_deletes.insert(key.as_str());
            }
            StoreMutation::PutBlob { namespace, key, .. }
                if namespace == PERCEPTION_MEDIA_NAMESPACE =>
            {
                mutations.media_puts.insert(key.as_str());
            }
            StoreMutation::DeleteBlob { namespace, key, .. }
                if namespace == PERCEPTION_MEDIA_NAMESPACE =>
            {
                mutations.media_deletes.insert(key.as_str());
            }
            _ => {}
        }
    }
    Ok(mutations)
}

fn validate_perception_source_state_mutations(
    batch: &StoreMutationBatch,
    before: &BackendTransactionState,
    after: &BackendTransactionState,
    episode_deltas: &BTreeMap<String, i128>,
) -> Result<()> {
    let mut count_puts = BTreeSet::new();
    for mutation in &batch.mutations {
        match mutation {
            StoreMutation::DeleteJson { namespace, .. }
                if namespace == PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE
                    || namespace == PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE =>
            {
                return Err(invalid("perception source count or ban cannot be deleted"));
            }
            StoreMutation::PutJson { namespace, key, .. }
                if namespace == PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE =>
            {
                validate_source_episode_count_put(
                    batch,
                    before,
                    after,
                    key,
                    episode_deltas,
                    &mut count_puts,
                )?;
            }
            StoreMutation::PutJson { namespace, key, .. }
                if namespace == PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE =>
            {
                validate_source_retention_ban_put(batch, before, after, key)?;
            }
            StoreMutation::DeleteJson { namespace, .. }
                if namespace == PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE =>
            {
                return Err(invalid("source authorization cannot be deleted"));
            }
            StoreMutation::PutJson { namespace, key, .. }
                if namespace == PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE =>
            {
                validate_source_authorization_put(batch, before, after, key)?;
            }
            StoreMutation::DeleteJson { namespace, .. }
                if namespace == PERCEPTION_SOURCE_FENCE_NAMESPACE =>
            {
                return Err(invalid("perception source fence cannot be deleted"));
            }
            StoreMutation::PutJson { namespace, key, .. }
                if namespace == PERCEPTION_SOURCE_FENCE_NAMESPACE =>
            {
                validate_source_fence_put(batch, before, after, key)?;
            }
            StoreMutation::DeleteJson { namespace, .. }
                if namespace == PERCEPTION_TURN_TAINT_NAMESPACE =>
            {
                return Err(invalid("perception turn taint cannot be deleted"));
            }
            StoreMutation::PutJson { namespace, key, .. }
                if namespace == PERCEPTION_TURN_TAINT_NAMESPACE =>
            {
                validate_turn_taint_put(batch, before, after, key)?;
            }
            _ => {}
        }
    }
    if count_puts != episode_deltas.keys().cloned().collect() {
        return Err(invalid("episode transaction lacks identity count CAS"));
    }
    Ok(())
}

fn validate_source_episode_count_put(
    batch: &StoreMutationBatch,
    before: &BackendTransactionState,
    after: &BackendTransactionState,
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
    let value = after
        .json
        .get(&(PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE.into(), key.into()))
        .ok_or_else(|| invalid("episode count post-image is absent"))?;
    let count: PerceptionSourceEpisodeCountV1 =
        bm_core::compact_runtime::json::from_value(value.clone())
            .map_err(|error| invalid(error.to_string()))?;
    count.validate_contract()?;
    let old = before
        .json
        .get(&(PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE.into(), key.into()))
        .map(|value| {
            bm_core::compact_runtime::json::from_value::<PerceptionSourceEpisodeCountV1>(
                value.clone(),
            )
        })
        .transpose()
        .map_err(|error| invalid(error.to_string()))?;
    if count.key()? != key
        || count.memory_space_id != batch.scope.memory_space_id
        || count.subject_id != batch.scope.subject_id
        || count.revision != old.as_ref().map_or(1, |old| old.revision + 1)
        || i128::from(count.active_count)
            != old.as_ref().map_or(0, |old| i128::from(old.active_count)) + delta
    {
        return Err(invalid("source episode count does not match exact delta"));
    }
    Ok(())
}

fn validate_source_retention_ban_put(
    batch: &StoreMutationBatch,
    before: &BackendTransactionState,
    after: &BackendTransactionState,
    key: &str,
) -> Result<()> {
    let value = after
        .json
        .get(&(PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE.into(), key.into()))
        .ok_or_else(|| invalid("source ban post-image is absent"))?;
    let ban: PerceptionSourceRetentionBanV1 =
        bm_core::compact_runtime::json::from_value(value.clone())
            .map_err(|error| invalid(error.to_string()))?;
    ban.validate_contract()?;
    let old = before
        .json
        .get(&(PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE.into(), key.into()))
        .map(|value| {
            bm_core::compact_runtime::json::from_value::<PerceptionSourceRetentionBanV1>(
                value.clone(),
            )
        })
        .transpose()
        .map_err(|error| invalid(error.to_string()))?;
    let remaining = after
        .json
        .get(&(PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE.into(), key.into()))
        .map(|value| {
            bm_core::compact_runtime::json::from_value::<PerceptionSourceEpisodeCountV1>(
                value.clone(),
            )
        })
        .transpose()
        .map_err(|error| invalid(error.to_string()))?;
    if ban.key()? != key
        || ban.memory_space_id != batch.scope.memory_space_id
        || ban.subject_id != batch.scope.subject_id
        || remaining
            .as_ref()
            .is_some_and(|count| count.active_count != 0)
        || ban.policy_revision != old.as_ref().map_or(1, |old| old.policy_revision + 1)
        || old.as_ref().is_some_and(|old| {
            ban.retention_ceiling > old.retention_ceiling
                || ban.updated_at_unix_secs < old.updated_at_unix_secs
        })
    {
        return Err(invalid("source ban lacks closed zero-episode post-image"));
    }
    Ok(())
}

fn validate_source_authorization_put(
    batch: &StoreMutationBatch,
    before: &BackendTransactionState,
    after: &BackendTransactionState,
    key: &str,
) -> Result<()> {
    let value = after
        .json
        .get(&(PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE.into(), key.into()))
        .ok_or_else(|| invalid("source authorization post-image is absent"))?;
    let authorization: PerceptionSourceAuthorizationV1 =
        bm_core::compact_runtime::json::from_value(value.clone())
            .map_err(|error| invalid(error.to_string()))?;
    authorization.validate_contract()?;
    let old_authorization = before
        .json
        .get(&(PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE.into(), key.into()))
        .map(|value| {
            bm_core::compact_runtime::json::from_value::<PerceptionSourceAuthorizationV1>(
                value.clone(),
            )
        })
        .transpose()
        .map_err(|error| invalid(error.to_string()))?;
    let is_restrictive_same_source = old_authorization.as_ref().is_some_and(|old| {
        authorization.tuple() == old.tuple()
            && authorization.retention_ceiling <= old.retention_ceiling
            && !authorization.retention_ceiling.permits_durable_semantic()
    });
    let policy_bound = if is_restrictive_same_source {
        old_authorization.as_ref().is_some_and(|old| {
            authorization.policy_manifest_revision == old.policy_manifest_revision
                && authorization.policy_manifest_digest == old.policy_manifest_digest
        })
    } else {
        (
            authorization.policy_manifest_revision,
            authorization.policy_manifest_digest.clone(),
        ) == policy_snapshot_from_state(after, &authorization.memory_space_id)?
    };
    if authorization.key()? != key
        || authorization.memory_space_id != batch.scope.memory_space_id
        || authorization.subject_id != batch.scope.subject_id
        || !policy_bound
    {
        return Err(invalid("source authorization scope or policy mismatch"));
    }
    if authorization.retention_ceiling.permits_durable_semantic()
        && broad_visual_retention_blocked_by_policy(
            after,
            &authorization.memory_space_id,
            &authorization.subject_id,
            authorization.updated_at_unix_secs,
        )?
    {
        return Err(invalid("broad memory prohibition denies source retention"));
    }
    if let Some(value) = after
        .json
        .get(&(PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE.into(), key.into()))
    {
        let ban: PerceptionSourceRetentionBanV1 =
            bm_core::compact_runtime::json::from_value(value.clone())
                .map_err(|error| invalid(error.to_string()))?;
        ban.validate_contract()?;
        if ban.key()? != key || authorization.retention_ceiling > ban.retention_ceiling {
            return Err(invalid("source authorization exceeds durable ban"));
        }
    }
    if let Some(old) = old_authorization {
        old.validate_contract()?;
        if old.key()? != key
            || authorization.tuple() < old.tuple()
            || authorization.authorization_generation <= old.authorization_generation
        {
            return Err(invalid("source authorization cannot move backward"));
        }
    }
    if let Some(fence_value) = after
        .json
        .get(&(PERCEPTION_SOURCE_FENCE_NAMESPACE.into(), key.into()))
    {
        let fence: PerceptionSourceFenceV1 =
            bm_core::compact_runtime::json::from_value(fence_value.clone())
                .map_err(|error| invalid(error.to_string()))?;
        fence.validate_contract()?;
        if fence.key()? != key
            || (authorization.tuple() <= fence.revoked_tuple()
                && authorization.retention_ceiling.permits_durable_semantic())
        {
            return Err(invalid("source authorization is already withdrawn"));
        }
    }
    Ok(())
}

fn validate_source_fence_put(
    batch: &StoreMutationBatch,
    before: &BackendTransactionState,
    after: &BackendTransactionState,
    key: &str,
) -> Result<()> {
    let value = after
        .json
        .get(&(PERCEPTION_SOURCE_FENCE_NAMESPACE.into(), key.into()))
        .ok_or_else(|| invalid("source fence post-image is absent"))?;
    let fence: PerceptionSourceFenceV1 = bm_core::compact_runtime::json::from_value(value.clone())
        .map_err(|error| invalid(error.to_string()))?;
    fence.validate_contract()?;
    if fence.key()? != key
        || fence.memory_space_id != batch.scope.memory_space_id
        || fence.subject_id != batch.scope.subject_id
    {
        return Err(invalid("source fence owner or scope mismatch"));
    }
    if let Some(old_value) = before
        .json
        .get(&(PERCEPTION_SOURCE_FENCE_NAMESPACE.into(), key.into()))
    {
        let old: PerceptionSourceFenceV1 =
            bm_core::compact_runtime::json::from_value(old_value.clone())
                .map_err(|error| invalid(error.to_string()))?;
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

fn validate_turn_taint_put(
    batch: &StoreMutationBatch,
    before: &BackendTransactionState,
    after: &BackendTransactionState,
    key: &str,
) -> Result<()> {
    let value = after
        .json
        .get(&(PERCEPTION_TURN_TAINT_NAMESPACE.into(), key.into()))
        .ok_or_else(|| invalid("perception turn taint post-image is absent"))?;
    let taint: PerceptionTurnTaintV1 = bm_core::compact_runtime::json::from_value(value.clone())
        .map_err(|error| invalid(error.to_string()))?;
    taint.validate_contract()?;
    if taint.key()? != key
        || taint.memory_space_id != batch.scope.memory_space_id
        || taint.subject_id != batch.scope.subject_id
    {
        return Err(invalid("perception turn taint scope mismatch"));
    }
    if let Some(old_value) = before
        .json
        .get(&(PERCEPTION_TURN_TAINT_NAMESPACE.into(), key.into()))
    {
        let old: PerceptionTurnTaintV1 =
            bm_core::compact_runtime::json::from_value(old_value.clone())
                .map_err(|error| invalid(error.to_string()))?;
        old.validate_contract()?;
        if old.first_seen_at_unix_secs != taint.first_seen_at_unix_secs
            || old.updated_at_unix_secs > taint.updated_at_unix_secs
            || old.retention_ceiling < taint.retention_ceiling
            || !old
                .source_commitments
                .iter()
                .all(|source| taint.source_commitments.contains(source))
        {
            return Err(invalid(
                "perception turn taint cannot loosen or lose sources",
            ));
        }
    }
    Ok(())
}

fn validate_visual_lineage_mutations(
    batch: &StoreMutationBatch,
    before: &BackendTransactionState,
    after: &BackendTransactionState,
    mutations: &PerceptionGraphMutations<'_>,
) -> Result<()> {
    for mutation in &batch.mutations {
        let (namespace, key) = match mutation {
            StoreMutation::PutJson { namespace, key, .. }
            | StoreMutation::DeleteJson { namespace, key, .. } => (namespace, key),
            _ => continue,
        };
        if namespace == crate::store_internal::LONG_TERM_VERSION_MATERIAL_NAMESPACE {
            let old = before
                .json
                .get(&(namespace.clone(), key.clone()))
                .map(|value| {
                    bm_core::compact_runtime::json::from_value::<
                        bm_core::memory::LongTermMemoryVersionMaterial,
                    >(value.clone())
                })
                .transpose()
                .map_err(|error| invalid(error.to_string()))?;
            let new = after
                .json
                .get(&(namespace.clone(), key.clone()))
                .map(|value| {
                    bm_core::compact_runtime::json::from_value::<
                        bm_core::memory::LongTermMemoryVersionMaterial,
                    >(value.clone())
                })
                .transpose()
                .map_err(|error| invalid(error.to_string()))?;
            if old
                .as_ref()
                .map(|material| &material.governed_content.perception_sources)
                != new
                    .as_ref()
                    .map(|material| &material.governed_content.perception_sources)
            {
                for source in old
                    .into_iter()
                    .chain(new)
                    .flat_map(|material| material.governed_content.perception_sources)
                {
                    let episode_key = perception_episode_storage_key(
                        &source.memory_space_id,
                        &source.subject_id,
                        &source.source,
                        &source.episode_id,
                    )?;
                    if !mutations.is_source_root_closed(&episode_key) {
                        return Err(invalid(
                            "long-term visual lineage changed without its dependents root",
                        ));
                    }
                }
            }
            continue;
        }
        if namespace
            != crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE
        {
            continue;
        }
        let old = before
            .json
            .get(&(namespace.clone(), key.clone()))
            .map(|value| {
                bm_core::compact_runtime::json::from_value::<bm_core::memory::TranscriptTurnHeader>(
                    value.clone(),
                )
            })
            .transpose()
            .map_err(|error| invalid(error.to_string()))?
            .filter(|header| header.turn_phase.is_settled());
        let new = after
            .json
            .get(&(namespace.clone(), key.clone()))
            .map(|value| {
                bm_core::compact_runtime::json::from_value::<bm_core::memory::TranscriptTurnHeader>(
                    value.clone(),
                )
            })
            .transpose()
            .map_err(|error| invalid(error.to_string()))?
            .filter(|header| header.turn_phase.is_settled());
        if let Some(header) = &new {
            validate_transcript_external_visual_inventory(after, header)?;
            if let Some(manifest) = &header.external_content_manifest {
                for usage in &manifest.uses {
                    let TranscriptExternalContentUseV1::Visual { source, .. } = usage else {
                        continue;
                    };
                    let previously_attested = old.as_ref().is_some_and(|previous| {
                        previous
                            .external_content_manifest
                            .as_ref()
                            .is_some_and(|prior| prior.uses.contains(usage))
                    });
                    let episode_key = perception_episode_storage_key(
                        &source.memory_space_id,
                        &source.subject_id,
                        &source.source,
                        &source.episode_id,
                    )?;
                    if !previously_attested
                        && !mutations.episode_puts.contains(episode_key.as_str())
                    {
                        return Err(invalid("fresh host visual claim lacks same-batch episode"));
                    }
                }
            }
        }
        let old_uses = old.as_ref().map(|record| &record.perception_source_uses);
        let new_uses = new.as_ref().map(|record| &record.perception_source_uses);
        if old_uses == new_uses {
            continue;
        }
        if let Some(record) = &new {
            for usage in &record.perception_source_uses {
                if let PerceptionReplyEvidenceV1::ReplayedOwner { owner } = &usage.delivery {
                    validate_replayed_source_in_state(
                        after,
                        &usage.source,
                        owner,
                        record.mounted_relationship_id.as_deref(),
                    )?;
                }
            }
        }
        for use_ref in old
            .into_iter()
            .chain(new)
            .flat_map(|record| record.perception_source_uses)
        {
            let source = &use_ref.source;
            let episode_key = perception_episode_storage_key(
                &source.memory_space_id,
                &source.subject_id,
                &source.source,
                &source.episode_id,
            )?;
            if !mutations.is_source_root_closed(&episode_key) {
                return Err(invalid(
                    "Transcript visual lineage changed without its dependents root",
                ));
            }
        }
    }
    Ok(())
}

fn build_expected_perception_dependents_edges(
    after: &BackendTransactionState,
    episode: &PerceptionEpisodeEvidenceV1,
    require_user_attachment_owner: bool,
) -> Result<Vec<PerceptionSourceDependentEdgeV1>> {
    let source_ref = episode.source_ref()?;
    let mut expected_edges = episode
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
        .collect::<Vec<_>>();
    let mut user_attachment_verified = !require_user_attachment_owner
        || !matches!(
            episode.origin_ref,
            PerceptionSourceRef::UserAttachment { .. }
        );
    for ((namespace, owner_key), value) in &after.json {
        if namespace
            != crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE
        {
            continue;
        }
        let header: bm_core::memory::TranscriptTurnHeader =
            bm_core::compact_runtime::json::from_value(value.clone())
                .map_err(|error| invalid(error.to_string()))?;
        if header.turn_phase.is_open()
            || !header
                .perception_source_uses
                .iter()
                .any(|usage| usage.source == source_ref)
        {
            continue;
        }
        if require_user_attachment_owner {
            if let PerceptionSourceRef::UserAttachment { message_id, .. } = &episode.origin_ref {
                user_attachment_verified |=
                    header.settled_summary.as_ref().is_some_and(|summary| {
                        summary.message_refs.iter().any(|message| {
                            message.settlement.is_none()
                                && message.message_id == *message_id
                                && message.role == "user"
                                && message.authority
                                    == bm_core::memory::MemoryEvidenceAuthority::UserAsserted
                        })
                    });
            }
        }
        let digest = bm_core::memory::CanonicalTurnCommitmentV1::from_turn_header(&header)?
            .perception_dependent_digest(header.lifecycle_state)?;
        expected_edges.push(PerceptionSourceDependentEdgeV1 {
            kind: PerceptionSourceDependentKindV1::TranscriptTurn,
            memory_space_id: header.key.memory_space_id.clone(),
            subject_id: header.mounted_subject_id.clone(),
            relationship_id: episode.relationship_id.clone(),
            owner_key: owner_key.clone(),
            owner_revision: Some(header.turn_seq),
            content_digest: digest,
        });
    }
    if !user_attachment_verified {
        return Err(invalid(
            "user-shared episode has no exact user message owner",
        ));
    }
    append_live_long_term_edges(after, &source_ref, &mut expected_edges)?;
    expected_edges.extend(live_soul_edges_for_source(&after.json, &source_ref)?);
    Ok(expected_edges)
}

fn validate_episode_puts(
    batch: &StoreMutationBatch,
    before: &BackendTransactionState,
    after: &BackendTransactionState,
    mutations: &mut PerceptionGraphMutations<'_>,
) -> Result<()> {
    for &key in &mutations.episode_puts {
        if before
            .json
            .contains_key(&(PERCEPTION_EPISODE_NAMESPACE.into(), key.into()))
            || after
                .json
                .contains_key(&(PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE.into(), key.into()))
        {
            return Err(invalid("episode owner is immutable or withdrawn"));
        }
        let value = after
            .json
            .get(&(PERCEPTION_EPISODE_NAMESPACE.into(), key.into()))
            .ok_or_else(|| invalid("episode post-image is absent"))?;
        let episode: PerceptionEpisodeEvidenceV1 =
            bm_core::compact_runtime::json::from_value(value.clone())
                .map_err(|error| invalid(error.to_string()))?;
        episode.validate_contract()?;
        if episode.key()? != key
            || episode.memory_space_id != batch.scope.memory_space_id
            || episode.subject_id != batch.scope.subject_id
        {
            return Err(invalid("episode owner differs from transaction scope"));
        }
        let fence_key = perception_source_fence_key(
            &episode.memory_space_id,
            &episode.subject_id,
            episode.relationship_id.as_deref(),
            &episode.source,
        )?;
        if let Some(value) = after
            .json
            .get(&(PERCEPTION_SOURCE_FENCE_NAMESPACE.into(), fence_key.clone()))
        {
            let fence: PerceptionSourceFenceV1 =
                bm_core::compact_runtime::json::from_value(value.clone())
                    .map_err(|error| invalid(error.to_string()))?;
            fence.validate_contract()?;
            if fence.key()? != fence_key
                || (episode.source.source_generation, episode.revoke_epoch) <= fence.revoked_tuple()
            {
                return Err(invalid("episode source generation was durably withdrawn"));
            }
        }
        let authorization_value = after
            .json
            .get(&(
                PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE.into(),
                fence_key.clone(),
            ))
            .ok_or_else(|| invalid("episode source lacks durable authorization"))?;
        let authorization: PerceptionSourceAuthorizationV1 =
            bm_core::compact_runtime::json::from_value(authorization_value.clone())
                .map_err(|error| invalid(error.to_string()))?;
        authorization.validate_contract()?;
        if authorization.key()? != fence_key
            || authorization.source != episode.source
            || authorization.source_kind != episode.source_kind
            || authorization.revoke_epoch != episode.revoke_epoch
            || authorization.authorization_generation != episode.authorization_generation
            || episode.retention_ceiling > authorization.retention_ceiling
            || !authorization.user_consent_attested
            || (
                authorization.policy_manifest_revision,
                authorization.policy_manifest_digest.clone(),
            ) != policy_snapshot_from_state(after, &episode.memory_space_id)?
            || broad_visual_retention_blocked_by_policy(
                after,
                &episode.memory_space_id,
                &episode.subject_id,
                authorization.updated_at_unix_secs,
            )?
        {
            return Err(invalid("episode exceeds durable source authorization"));
        }
        let historical_value = after
            .json
            .get(&(
                PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE.into(),
                key.into(),
            ))
            .ok_or_else(|| invalid("new episode lacks historical authorization"))?;
        let historical: PerceptionHistoricalAuthorizationV1 =
            bm_core::compact_runtime::json::from_value(historical_value.clone())
                .map_err(|error| invalid(error.to_string()))?;
        if before.json.contains_key(&(
            PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE.into(),
            key.into(),
        )) || historical
            != project_perception_historical_authorization(&episode, &authorization)?
        {
            return Err(invalid(
                "new episode historical authorization differs from active",
            ));
        }
        if let Some(value) = after.json.get(&(
            PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE.into(),
            fence_key.clone(),
        )) {
            let ban: PerceptionSourceRetentionBanV1 =
                bm_core::compact_runtime::json::from_value(value.clone())
                    .map_err(|error| invalid(error.to_string()))?;
            ban.validate_contract()?;
            if ban.key()? != fence_key || episode.retention_ceiling > ban.retention_ceiling {
                return Err(invalid("episode exceeds source identity retention ban"));
            }
        }
        if let Some(media) = &episode.media {
            if !mutations.media_puts.remove(media.key.as_str()) {
                return Err(invalid("episode media blob is not in the same transaction"));
            }
            let bytes = after
                .blobs
                .get(&(PERCEPTION_MEDIA_NAMESPACE.into(), media.key.clone()))
                .ok_or_else(|| invalid("episode media post-image is absent"))?;
            if bytes.len() != media.byte_len
                || format!("sha256:{:x}", Sha256::digest(bytes)) != media.sha256
            {
                return Err(invalid("episode media bytes differ from owner digest"));
            }
        }
        if !mutations.root_puts.remove(key) {
            return Err(invalid("episode insert lacks a dependents root"));
        }
        let root_value = after
            .json
            .get(&(PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE.into(), key.into()))
            .ok_or_else(|| invalid("dependents root post-image is absent"))?;
        let root: PerceptionSourceDependentsRootV1 =
            bm_core::compact_runtime::json::from_value(root_value.clone())
                .map_err(|error| invalid(error.to_string()))?;
        root.validate_contract()?;
        let source_ref = episode.source_ref()?;
        let expected_edges = build_expected_perception_dependents_edges(after, &episode, true)?;
        let expected_root = PerceptionSourceDependentsRootV1::new(source_ref, expected_edges)?;
        if root != expected_root {
            return Err(invalid(
                "new dependents root differs from exact episode owners",
            ));
        }
    }
    Ok(())
}

fn validate_dependents_root_updates(
    before: &BackendTransactionState,
    after: &BackendTransactionState,
    mutations: &mut PerceptionGraphMutations<'_>,
) -> Result<()> {
    for key in std::mem::take(&mut mutations.root_puts) {
        let before_episode = before
            .json
            .get(&(PERCEPTION_EPISODE_NAMESPACE.into(), key.into()))
            .ok_or_else(|| invalid("dependents update lacks an existing episode"))?;
        if after
            .json
            .get(&(PERCEPTION_EPISODE_NAMESPACE.into(), key.into()))
            != Some(before_episode)
        {
            return Err(invalid("dependents update cannot change episode owner"));
        }
        let episode: PerceptionEpisodeEvidenceV1 =
            bm_core::compact_runtime::json::from_value(before_episode.clone())
                .map_err(|error| invalid(error.to_string()))?;
        episode.validate_contract()?;
        if episode.key()? != key {
            return Err(invalid("dependents update episode key mismatch"));
        }
        let before_root = before
            .json
            .get(&(PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE.into(), key.into()))
            .ok_or_else(|| invalid("dependents update lacks an existing root"))?;
        let old: PerceptionSourceDependentsRootV1 =
            bm_core::compact_runtime::json::from_value(before_root.clone())
                .map_err(|error| invalid(error.to_string()))?;
        old.validate_contract()?;
        if old.source != episode.source_ref()? {
            return Err(invalid("dependents update source differs from episode"));
        }
        let after_root = after
            .json
            .get(&(PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE.into(), key.into()))
            .ok_or_else(|| invalid("dependents update post-image is absent"))?;
        let new: PerceptionSourceDependentsRootV1 =
            bm_core::compact_runtime::json::from_value(after_root.clone())
                .map_err(|error| invalid(error.to_string()))?;
        new.validate_contract()?;
        let source_ref = episode.source_ref()?;
        let expected_edges = build_expected_perception_dependents_edges(after, &episode, false)?;
        if new != PerceptionSourceDependentsRootV1::new(source_ref, expected_edges)? {
            return Err(invalid(
                "dependents update does not match exact live owners",
            ));
        }
    }
    Ok(())
}

fn validate_episode_deletes(
    batch: &StoreMutationBatch,
    before: &BackendTransactionState,
    after: &BackendTransactionState,
    mutations: &mut PerceptionGraphMutations<'_>,
) -> Result<()> {
    for &key in &mutations.episode_deletes {
        let value = before
            .json
            .get(&(PERCEPTION_EPISODE_NAMESPACE.into(), key.into()))
            .ok_or_else(|| invalid("episode delete lacks a typed before-image"))?;
        let episode: PerceptionEpisodeEvidenceV1 =
            bm_core::compact_runtime::json::from_value(value.clone())
                .map_err(|error| invalid(error.to_string()))?;
        episode.validate_contract()?;
        if episode.key()? != key
            || episode.memory_space_id != batch.scope.memory_space_id
            || episode.subject_id != batch.scope.subject_id
        {
            return Err(invalid("episode delete differs from transaction scope"));
        }
        let fence_key = perception_source_fence_key(
            &episode.memory_space_id,
            &episode.subject_id,
            episode.relationship_id.as_deref(),
            &episode.source,
        )?;
        let fence_value = after
            .json
            .get(&(PERCEPTION_SOURCE_FENCE_NAMESPACE.into(), fence_key.clone()))
            .ok_or_else(|| invalid("episode delete lacks durable source fence"))?;
        let fence: PerceptionSourceFenceV1 =
            bm_core::compact_runtime::json::from_value(fence_value.clone())
                .map_err(|error| invalid(error.to_string()))?;
        fence.validate_contract()?;
        if fence.key()? != fence_key
            || fence.revoked_tuple() < (episode.source.source_generation, episode.revoke_epoch)
        {
            return Err(invalid("episode delete lacks advanced source fence"));
        }
        if !mutations.tombstone_puts.remove(key) {
            return Err(invalid("episode delete lacks a durable tombstone"));
        }
        if !mutations.root_deletes.remove(key) {
            return Err(invalid("episode delete lacks dependents root deletion"));
        }
        let historical_value = before
            .json
            .get(&(
                PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE.into(),
                key.into(),
            ))
            .ok_or_else(|| invalid("episode delete lacks historical authorization"))?;
        let historical: PerceptionHistoricalAuthorizationV1 =
            bm_core::compact_runtime::json::from_value(historical_value.clone())
                .map_err(|error| invalid(error.to_string()))?;
        if historical.key()? != key
            || after.json.contains_key(&(
                PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE.into(),
                key.into(),
            ))
        {
            return Err(invalid("episode delete leaves historical authorization"));
        }
        historical.validate_episode(&episode)?;
        let tombstone_value = after
            .json
            .get(&(PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE.into(), key.into()))
            .ok_or_else(|| invalid("episode tombstone post-image is absent"))?;
        let tombstone: PerceptionEpisodeTombstoneV1 =
            bm_core::compact_runtime::json::from_value(tombstone_value.clone())
                .map_err(|error| invalid(error.to_string()))?;
        if tombstone.key()? != key
            || tombstone.withdrawn_content_digest != episode.content_digest()?
            || tombstone.revoke_epoch != episode.revoke_epoch
        {
            return Err(invalid("episode tombstone differs from withdrawn source"));
        }
        let root_value = before
            .json
            .get(&(PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE.into(), key.into()))
            .ok_or_else(|| invalid("episode delete lacks dependents before-image"))?;
        let root: PerceptionSourceDependentsRootV1 =
            bm_core::compact_runtime::json::from_value(root_value.clone())
                .map_err(|error| invalid(error.to_string()))?;
        root.validate_contract()?;
        let source_ref = episode.source_ref()?;
        if root.source != source_ref
            || after
                .json
                .contains_key(&(PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE.into(), key.into()))
        {
            return Err(invalid("episode delete has unresolved dependents"));
        }
        if root.edges.iter().any(|edge| {
            !matches!(
                edge.kind,
                PerceptionSourceDependentKindV1::MediaEvidence
                    | PerceptionSourceDependentKindV1::TranscriptTurn
                    | PerceptionSourceDependentKindV1::LongTermOwnerRevision
                    | PerceptionSourceDependentKindV1::SoulRoot
                    | PerceptionSourceDependentKindV1::SoulRevision
            )
        }) {
            return Err(invalid("episode delete has unsupported dependent kind"));
        }
        for ((namespace, _), value) in &after.json {
            if namespace
                != crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE
            {
                continue;
            }
            let header: bm_core::memory::TranscriptTurnHeader =
                bm_core::compact_runtime::json::from_value(value.clone())
                    .map_err(|error| invalid(error.to_string()))?;
            if header.turn_phase.is_settled()
                && header
                    .perception_source_uses
                    .iter()
                    .any(|usage| usage.source == source_ref)
            {
                return Err(invalid("episode delete leaves a live Transcript dependent"));
            }
        }
        let mut live_long_term = Vec::new();
        append_live_long_term_edges(after, &source_ref, &mut live_long_term)?;
        if !live_long_term.is_empty()
            || !live_soul_edges_for_source(&after.json, &source_ref)?.is_empty()
        {
            return Err(invalid("episode delete leaves a live derived dependent"));
        }
        if let Some(media) = &episode.media {
            if !mutations.media_deletes.remove(media.key.as_str()) {
                return Err(invalid("episode media is not deleted atomically"));
            }
            if after
                .blobs
                .contains_key(&(PERCEPTION_MEDIA_NAMESPACE.into(), media.key.clone()))
            {
                return Err(invalid("episode media remains after deletion"));
            }
        }
    }
    Ok(())
}

/// Full import gate. A snapshot is admitted only when every visual owner and
/// reverse dependency survives as a closed typed graph, including media bytes.
pub(crate) fn validate_perception_store_image(state: &BackendTransactionState) -> Result<()> {
    validate_perception_graph(state, |owner| {
        verify_media_content(
            owner,
            state
                .blobs
                .get(&(PERCEPTION_MEDIA_NAMESPACE.into(), owner.key.clone()))
                .map(Vec::as_slice),
        )
    })?;
    for (namespace, key) in state.blobs.keys() {
        if namespace == PERCEPTION_MEDIA_NAMESPACE {
            verify_media_owner(key, |episode| {
                Ok(state
                    .json
                    .get(&(PERCEPTION_EPISODE_NAMESPACE.into(), episode.into()))
                    .cloned())
            })?;
        }
    }
    Ok(())
}

/// Both a portable snapshot and an indexed Store verify the same visual graph.
/// Payloads are consumed individually and can be released after hashing.
pub(crate) fn validate_perception_graph(
    state: &BackendTransactionState,
    media: impl FnMut(&PerceptionMediaOwnerRefV1) -> Result<()>,
) -> Result<()> {
    validate_perception_graph_at(
        state,
        None,
        |_, local| Ok(local),
        |_, episode, state| {
            let mut expected = EpisodeDependents::new(episode)?;
            for ((ns, key), v) in &state.json {
                expected.observe(ns, key, v, state)?;
            }
            expected.finish(state)
        },
        media,
    )
}

/// Verify one physical owner against its complete incoming and outgoing source
/// edges. The SQLite verifier supplies the independently counted camera inventory.
/// Whole-image callers use the same checks with their local episode counts.
pub(crate) fn validate_perception_graph_at(
    state: &BackendTransactionState,
    focus: Option<(&str, &str)>,
    mut exact_count: impl FnMut(&str, u64) -> Result<u64>,
    mut expected_root: impl FnMut(
        &str,
        &PerceptionEpisodeEvidenceV1,
        &BackendTransactionState,
    ) -> Result<PerceptionSourceDependentsRootV1>,
    mut media: impl FnMut(&PerceptionMediaOwnerRefV1) -> Result<()>,
) -> Result<()> {
    let selected =
        |namespace: &str, key: &str| focus.is_none_or(|address| address == (namespace, key));
    let mut episodes = BTreeMap::<String, PerceptionEpisodeEvidenceV1>::new();
    let mut roots = BTreeMap::<String, PerceptionSourceDependentsRootV1>::new();
    let mut historical_authorizations =
        BTreeMap::<String, PerceptionHistoricalAuthorizationV1>::new();
    let mut active_counts = BTreeMap::<String, u64>::new();
    for ((namespace, key), value) in &state.json {
        match namespace.as_str() {
            PERCEPTION_EPISODE_NAMESPACE => {
                let episode: PerceptionEpisodeEvidenceV1 =
                    bm_core::compact_runtime::json::from_value(value.clone())
                        .map_err(|error| invalid(error.to_string()))?;
                episode.validate_contract()?;
                if episode.key()? != *key {
                    return Err(invalid("snapshot episode physical key mismatch"));
                }
                let identity = perception_source_fence_key(
                    &episode.memory_space_id,
                    &episode.subject_id,
                    episode.relationship_id.as_deref(),
                    &episode.source,
                )?;
                *active_counts.entry(identity).or_default() += 1;
                episodes.insert(key.clone(), episode);
            }
            PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE => {
                let root: PerceptionSourceDependentsRootV1 =
                    bm_core::compact_runtime::json::from_value(value.clone())
                        .map_err(|error| invalid(error.to_string()))?;
                root.validate_contract()?;
                if perception_episode_storage_key(
                    &root.source.memory_space_id,
                    &root.source.subject_id,
                    &root.source.source,
                    &root.source.episode_id,
                )? != *key
                {
                    return Err(invalid("snapshot dependents root physical key mismatch"));
                }
                roots.insert(key.clone(), root);
            }
            PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE => {
                let tombstone: PerceptionEpisodeTombstoneV1 =
                    bm_core::compact_runtime::json::from_value(value.clone())
                        .map_err(|error| invalid(error.to_string()))?;
                tombstone.validate_contract()?;
                if tombstone.key()? != *key {
                    return Err(invalid("snapshot tombstone physical key mismatch"));
                }
            }
            PERCEPTION_SOURCE_FENCE_NAMESPACE => {
                let fence: PerceptionSourceFenceV1 =
                    bm_core::compact_runtime::json::from_value(value.clone())
                        .map_err(|error| invalid(error.to_string()))?;
                fence.validate_contract()?;
                if fence.key()? != *key {
                    return Err(invalid("snapshot source fence key mismatch"));
                }
            }
            PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE => {
                let authorization: PerceptionSourceAuthorizationV1 =
                    bm_core::compact_runtime::json::from_value(value.clone())
                        .map_err(|error| invalid(error.to_string()))?;
                authorization.validate_contract()?;
                if authorization.key()? != *key {
                    return Err(invalid("snapshot source authorization key mismatch"));
                }
                if let Some(ban_value) = state.json.get(&(
                    PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE.into(),
                    key.clone(),
                )) {
                    let ban: PerceptionSourceRetentionBanV1 =
                        bm_core::compact_runtime::json::from_value(ban_value.clone())
                            .map_err(|error| invalid(error.to_string()))?;
                    ban.validate_contract()?;
                    if ban.key()? != *key || authorization.retention_ceiling > ban.retention_ceiling
                    {
                        return Err(invalid("snapshot live authorization exceeds source ban"));
                    }
                }
            }
            PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE => {
                let historical: PerceptionHistoricalAuthorizationV1 =
                    bm_core::compact_runtime::json::from_value(value.clone())
                        .map_err(|error| invalid(error.to_string()))?;
                historical.validate_contract()?;
                if historical.key()? != *key {
                    return Err(invalid("snapshot historical authorization key mismatch"));
                }
                historical_authorizations.insert(key.clone(), historical);
            }
            PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE => {
                let ban: PerceptionSourceRetentionBanV1 =
                    bm_core::compact_runtime::json::from_value(value.clone())
                        .map_err(|error| invalid(error.to_string()))?;
                ban.validate_contract()?;
                if ban.key()? != *key {
                    return Err(invalid("snapshot source ban key mismatch"));
                }
            }
            PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE => {
                let count: PerceptionSourceEpisodeCountV1 =
                    bm_core::compact_runtime::json::from_value(value.clone())
                        .map_err(|error| invalid(error.to_string()))?;
                count.validate_contract()?;
                if count.key()? != *key {
                    return Err(invalid("snapshot source count key mismatch"));
                }
            }
            _ => {}
        }
    }
    for (key, episode) in &episodes {
        if !selected(PERCEPTION_EPISODE_NAMESPACE, key) {
            continue;
        }
        if state
            .json
            .contains_key(&(PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE.into(), key.clone()))
        {
            return Err(invalid("snapshot episode has tombstone"));
        }
        let source = episode.source_ref()?;
        let root = roots
            .get(key)
            .ok_or_else(|| invalid("snapshot episode lacks dependents root"))?;
        if root.source != source {
            return Err(invalid("snapshot episode root differs from source"));
        }
        let identity = perception_source_fence_key(
            &episode.memory_space_id,
            &episode.subject_id,
            episode.relationship_id.as_deref(),
            &episode.source,
        )?;
        historical_authorizations
            .get(key)
            .ok_or_else(|| invalid("snapshot episode lacks historical authorization"))?
            .validate_episode(episode)?;
        let count_value = state
            .json
            .get(&(PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE.into(), identity))
            .ok_or_else(|| invalid("snapshot episode lacks source count"))?;
        let count: PerceptionSourceEpisodeCountV1 =
            bm_core::compact_runtime::json::from_value(count_value.clone())
                .map_err(|error| invalid(error.to_string()))?;
        let count_identity = count.key()?;
        if count.active_count
            != exact_count(
                &count_identity,
                active_counts.get(&count_identity).copied().unwrap_or(0),
            )?
        {
            return Err(invalid("snapshot episode count differs from active owners"));
        }
        if let Some(owner) = &episode.media {
            media(owner)?;
        }
        let exact_root = expected_root(key, episode, state)?;
        if *root != exact_root {
            return Err(invalid(
                "snapshot visual reverse source graph is incomplete",
            ));
        }
    }
    for key in roots.keys() {
        if selected(PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE, key) && !episodes.contains_key(key) {
            return Err(invalid("snapshot has orphan perception dependents root"));
        }
    }
    for key in historical_authorizations.keys() {
        if selected(PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE, key)
            && !episodes.contains_key(key)
        {
            return Err(invalid("snapshot has orphan historical authorization"));
        }
    }
    for ((namespace, key), value) in &state.json {
        if !selected(namespace, key) {
            continue;
        }
        if namespace
            == crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE
        {
            let header: bm_core::memory::TranscriptTurnHeader =
                bm_core::compact_runtime::json::from_value(value.clone())
                    .map_err(|error| invalid(error.to_string()))?;
            if header.turn_phase.is_open() {
                continue;
            }
            validate_transcript_external_visual_inventory(state, &header)?;
            for usage in &header.perception_source_uses {
                let source = &usage.source;
                let episode_key = perception_episode_storage_key(
                    &source.memory_space_id,
                    &source.subject_id,
                    &source.source,
                    &source.episode_id,
                )?;
                if episodes
                    .get(&episode_key)
                    .is_none_or(|episode| episode.source_ref().ok().as_ref() != Some(source))
                {
                    return Err(invalid("snapshot Transcript has dangling visual source"));
                }
            }
        }
        if namespace == crate::store_internal::LONG_TERM_VERSION_MATERIAL_NAMESPACE {
            let material: bm_core::memory::LongTermMemoryVersionMaterial =
                bm_core::compact_runtime::json::from_value(value.clone())
                    .map_err(|error| invalid(error.to_string()))?;
            for source in &material.governed_content.perception_sources {
                let episode_key = perception_episode_storage_key(
                    &source.memory_space_id,
                    &source.subject_id,
                    &source.source,
                    &source.episode_id,
                )?;
                if episodes
                    .get(&episode_key)
                    .is_none_or(|episode| episode.source_ref().ok().as_ref() != Some(source))
                {
                    return Err(invalid(
                        "snapshot long-term owner has dangling visual source",
                    ));
                }
            }
        }
        if namespace == PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE {
            let count: PerceptionSourceEpisodeCountV1 =
                bm_core::compact_runtime::json::from_value(value.clone())
                    .map_err(|error| invalid(error.to_string()))?;
            if count.active_count != exact_count(key, active_counts.get(key).copied().unwrap_or(0))?
            {
                return Err(invalid("snapshot source episode count is not exact"));
            }
        }
        if namespace == PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE
            && exact_count(key, active_counts.get(key).copied().unwrap_or(0))? != 0
        {
            return Err(invalid("snapshot source ban retains active episodes"));
        }
    }
    Ok(())
}

pub(crate) fn verify_media_content(
    owner: &PerceptionMediaOwnerRefV1,
    bytes: Option<&[u8]>,
) -> Result<()> {
    let bytes = bytes.ok_or_else(|| invalid("snapshot media owner blob is missing"))?;
    if bytes.len() != owner.byte_len
        || format!("sha256:{:x}", Sha256::digest(bytes)) != owner.sha256
    {
        return Err(invalid("snapshot media blob differs from owner digest"));
    }
    Ok(())
}

pub(crate) fn verify_media_owner(
    key: &str,
    mut read: impl FnMut(&str) -> Result<Option<serde_json::Value>>,
) -> Result<()> {
    let orphan = || invalid("snapshot has orphan perception media blob");
    let episode_key = key
        .strip_prefix(super::MEDIA_KEY_PREFIX)
        .ok_or_else(orphan)?;
    let value = read(episode_key)?.ok_or_else(orphan)?;
    let episode: PerceptionEpisodeEvidenceV1 =
        bm_core::compact_runtime::json::from_value(value).map_err(|e| invalid(e.to_string()))?;
    if !episode.media.as_ref().is_some_and(|media| media.key == key) {
        return Err(orphan());
    }
    Ok(())
}
