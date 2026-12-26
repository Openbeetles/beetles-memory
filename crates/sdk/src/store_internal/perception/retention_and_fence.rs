#![allow(unused_imports)]
use super::*;

impl StorePlatform {
    /// Aggregate every episode Put/Delete in the eventual batch before
    /// signing it. Multiple sibling deletions share one identity counter CAS.
    pub(crate) fn plan_perception_source_episode_count_delta(
        &self,
        mutations: &[StoreMutation],
    ) -> Result<(Vec<StoreMutation>, Vec<StoreJsonPrecondition>)> {
        let mut by_identity = BTreeMap::<String, (PerceptionEpisodeEvidenceV1, i128)>::new();
        for mutation in mutations {
            let (episode, delta) = match mutation {
                StoreMutation::PutJson {
                    namespace, value, ..
                } if namespace == PERCEPTION_EPISODE_NAMESPACE => {
                    let episode: PerceptionEpisodeEvidenceV1 =
                        bm_core::compact_runtime::json::from_value_ref(value)
                            .map_err(|error| invalid(error.to_string()))?;
                    episode.validate_contract()?;
                    (episode, 1_i128)
                }
                StoreMutation::DeleteJson { namespace, key, .. }
                    if namespace == PERCEPTION_EPISODE_NAMESPACE =>
                {
                    let value = self
                        .read_json_docs_by_keys(
                            PERCEPTION_EPISODE_NAMESPACE,
                            std::slice::from_ref(key),
                        )?
                        .into_iter()
                        .next()
                        .ok_or_else(|| invalid("deleted episode count owner is absent"))?
                        .value;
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
            let old_value = self
                .read_json_docs_by_keys(
                    PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE,
                    std::slice::from_ref(&key),
                )?
                .into_iter()
                .next()
                .map(|document| document.value);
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
                Some(value) => StoreJsonPrecondition::Exact {
                    namespace: PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE.into(),
                    key: key.clone(),
                    value,
                },
                None => StoreJsonPrecondition::Absent {
                    namespace: PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE.into(),
                    key: key.clone(),
                },
            });
            count_mutations.push(StoreMutation::put_json(
                PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE,
                key,
                bm_core::compact_runtime::json::to_value(next)
                    .map_err(|error| invalid(error.to_string()))?,
                MemoryStoreEventKind::MemoryControl,
            ));
        }
        Ok((count_mutations, preconditions))
    }

    pub(crate) fn broad_visual_retention_blocked_at(
        &self,
        memory_space_id: &str,
        subject_id: &str,
        now_secs: u64,
    ) -> Result<bool> {
        broad_visual_retention_blocked_with_reader(
            memory_space_id,
            subject_id,
            now_secs,
            self.capacity().kv_max_entries,
            &mut |ns, key| self.read_single_json_doc_by_key(ns, key),
        )
    }

    fn read_single_json_doc_by_key(
        &self,
        namespace: &str,
        key: &str,
    ) -> Result<Option<serde_json::Value>> {
        Ok(self
            .read_json_docs_by_keys(namespace, std::slice::from_ref(&key.to_owned()))?
            .into_iter()
            .next()
            .map(|document| document.value))
    }

    pub(crate) fn read_perception_source_authorization(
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
        let value = self
            .read_json_docs_by_keys(
                PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE,
                std::slice::from_ref(&key),
            )?
            .into_iter()
            .next()
            .map(|document| document.value);
        let Some(value) = value else { return Ok(None) };
        let authorization: PerceptionSourceAuthorizationV1 =
            bm_core::compact_runtime::json::from_value(value)
                .map_err(|error| invalid(error.to_string()))?;
        authorization.validate_contract()?;
        if authorization.key()? != key {
            return Err(invalid("source authorization key differs from owner"));
        }
        Ok(Some(authorization))
    }

    pub(crate) fn read_perception_source_retention_ban(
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
        let value = self
            .read_json_docs_by_keys(
                PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE,
                std::slice::from_ref(&key),
            )?
            .into_iter()
            .next()
            .map(|document| document.value);
        let Some(value) = value else { return Ok(None) };
        let ban: PerceptionSourceRetentionBanV1 = bm_core::compact_runtime::json::from_value(value)
            .map_err(|error| invalid(error.to_string()))?;
        ban.validate_contract()?;
        if ban.key()? != key {
            return Err(invalid("source retention ban key differs from owner"));
        }
        Ok(Some(ban))
    }

    pub(crate) fn plan_perception_source_retention_ban_for_withdrawal(
        &self,
        sources: &[PerceptionEpisodeSourceRef],
        retention_ceiling: PerceptionRetentionCeiling,
        now_secs: u64,
    ) -> Result<(Vec<StoreMutation>, Vec<StoreJsonPrecondition>)> {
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
        let mut mutations = Vec::new();
        let mut preconditions = Vec::new();
        for (key, source) in identities {
            let old_value = self
                .read_json_docs_by_keys(
                    PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE,
                    std::slice::from_ref(&key),
                )?
                .into_iter()
                .next()
                .map(|document| document.value);
            let old =
                old_value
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
                Some(value) => StoreJsonPrecondition::Exact {
                    namespace: PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE.into(),
                    key: key.clone(),
                    value,
                },
                None => StoreJsonPrecondition::Absent {
                    namespace: PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE.into(),
                    key: key.clone(),
                },
            });
            mutations.push(StoreMutation::put_json(
                PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE,
                key,
                bm_core::compact_runtime::json::to_value(ban)
                    .map_err(|error| invalid(error.to_string()))?,
                MemoryStoreEventKind::MemoryControl,
            ));
        }
        Ok((mutations, preconditions))
    }

    pub(crate) fn plan_perception_source_authorization_downgrade(
        &self,
        source: &PerceptionEpisodeSourceRef,
        retention_ceiling: PerceptionRetentionCeiling,
        now_secs: u64,
    ) -> Result<(Vec<StoreMutation>, Vec<StoreJsonPrecondition>)> {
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
            .read_json_docs_by_keys(
                PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE,
                std::slice::from_ref(&key),
            )?
            .into_iter()
            .next()
            .ok_or_else(|| invalid("source authorization downgrade lacks prior owner"))?
            .value;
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
        // Restrictive withdrawal preserves the authorization's historical
        // policy anchor. A concurrently updated policy cannot make this
        // already-disabled source eligible for new durable intake.
        next.updated_at_unix_secs = now_secs.max(old.updated_at_unix_secs);
        next.validate_contract()?;
        Ok((
            vec![StoreMutation::put_json(
                PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE,
                key.clone(),
                bm_core::compact_runtime::json::to_value(next)
                    .map_err(|error| invalid(error.to_string()))?,
                MemoryStoreEventKind::MemoryControl,
            )],
            vec![StoreJsonPrecondition::Exact {
                namespace: PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE.into(),
                key,
                value,
            }],
        ))
    }

    pub(crate) fn assert_perception_source_authorized(
        &self,
        scope: &PerceptionScope,
        source: &PerceptionSourceKey,
        source_kind: PerceptionSourceKind,
        revoke_epoch: u64,
        authorization_generation: u64,
        requested_retention: PerceptionRetentionCeiling,
    ) -> Result<()> {
        let authorization = self
            .read_perception_source_authorization(scope, source)?
            .ok_or_else(|| invalid("perception source has no durable authorization"))?;
        if authorization.source != *source
            || authorization.source_kind != source_kind
            || authorization.revoke_epoch != revoke_epoch
            || authorization.authorization_generation != authorization_generation
            || requested_retention > authorization.retention_ceiling
            || (requested_retention.permits_durable_semantic()
                && !authorization.user_consent_attested)
            || (
                authorization.policy_manifest_revision,
                authorization.policy_manifest_digest.clone(),
            ) != self.current_perception_policy_manifest(&scope.memory_space_id)?
            || self
                .read_perception_source_retention_ban(scope, source)?
                .is_some_and(|ban| requested_retention > ban.retention_ceiling)
        {
            return Err(invalid(
                "perception source authorization does not permit use",
            ));
        }
        self.assert_perception_source_live(scope, source, revoke_epoch)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn register_perception_source_authorization(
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
    ) -> Result<Option<StoreMutationBatchReport>> {
        if event_scope.memory_space_id != scope.memory_space_id
            || event_scope.subject_id != scope.subject_id
        {
            return Err(invalid("source authorization event scope mismatch"));
        }
        self.assert_perception_source_live(scope, source, revoke_epoch)?;
        if self
            .read_perception_source_retention_ban(scope, source)?
            .is_some_and(|ban| retention_ceiling > ban.retention_ceiling)
        {
            return Err(invalid("source registration exceeds durable retention ban"));
        }
        if retention_ceiling.permits_durable_semantic()
            && self.broad_visual_retention_blocked_at(
                &scope.memory_space_id,
                &scope.subject_id,
                now_secs,
            )?
        {
            return Err(invalid(
                "broad memory prohibition denies durable visual retention",
            ));
        }
        let policy_precondition =
            self.perception_policy_manifest_precondition(&scope.memory_space_id)?;
        let (policy_manifest_revision, policy_manifest_digest) =
            policy_snapshot_from_precondition(&policy_precondition)?;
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
        let old_value = self
            .read_json_docs_by_keys(
                PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE,
                std::slice::from_ref(&key),
            )?
            .into_iter()
            .next()
            .map(|document| document.value);
        if let Some(value) = &old_value {
            let old: PerceptionSourceAuthorizationV1 =
                bm_core::compact_runtime::json::from_value_ref(value)
                    .map_err(|error| invalid(error.to_string()))?;
            old.validate_contract()?;
            if old.key()? != key {
                return Err(invalid("source authorization owner is corrupt"));
            }
            if next.tuple() < old.tuple() || authorization_generation < old.authorization_generation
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
                return Ok(None);
            }
        }
        let precondition = match old_value {
            Some(value) => StoreJsonPrecondition::Exact {
                namespace: PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE.into(),
                key: key.clone(),
                value,
            },
            None => StoreJsonPrecondition::Absent {
                namespace: PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE.into(),
                key: key.clone(),
            },
        };
        let batch = StoreMutationBatch {
            transaction_id,
            operation: "perception_source_authorize".into(),
            scope: event_scope,
            mutations: vec![StoreMutation::put_json(
                PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE,
                key,
                bm_core::compact_runtime::json::to_value(next)
                    .map_err(|error| invalid(error.to_string()))?,
                MemoryStoreEventKind::MemoryControl,
            )],
        };
        let budget = self.current_runtime_budget(now_secs);
        self.commit_governed_memory_transaction_with_runtime_budget_at(
            batch,
            &[precondition, policy_precondition],
            &budget,
            now_secs,
        )
        .map(Some)
    }

    /// A single CAS anchor covers the complete set of policies, including a
    /// newly added prohibition that did not exist when the draft was planned.
    pub(crate) fn perception_policy_manifest_precondition(
        &self,
        memory_space_id: &str,
    ) -> Result<StoreJsonPrecondition> {
        perception_policy_manifest_precondition_with_reader(
            memory_space_id,
            self.capacity().kv_max_entries,
            &mut |ns, key| self.read_single_json_doc_by_key(ns, key),
        )
    }

    pub(crate) fn current_perception_policy_manifest(
        &self,
        memory_space_id: &str,
    ) -> Result<(u64, Option<String>)> {
        let precondition = self.perception_policy_manifest_precondition(memory_space_id)?;
        policy_snapshot_from_precondition(&precondition)
    }

    pub(crate) fn read_perception_source_fence(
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
        let value = self
            .read_json_docs_by_keys(
                PERCEPTION_SOURCE_FENCE_NAMESPACE,
                std::slice::from_ref(&key),
            )?
            .into_iter()
            .next()
            .map(|document| document.value);
        let Some(value) = value else { return Ok(None) };
        let fence: PerceptionSourceFenceV1 = bm_core::compact_runtime::json::from_value(value)
            .map_err(|error| invalid(error.to_string()))?;
        fence.validate_contract()?;
        if fence.key()? != key {
            return Err(invalid("source fence key differs from its owner"));
        }
        Ok(Some(fence))
    }

    pub(crate) fn assert_perception_source_live(
        &self,
        scope: &PerceptionScope,
        source: &PerceptionSourceKey,
        revoke_epoch: u64,
    ) -> Result<()> {
        if let Some(fence) = self.read_perception_source_fence(scope, source)? {
            if (source.source_generation, revoke_epoch) <= fence.revoked_tuple() {
                return Err(invalid(
                    "perception source generation was durably withdrawn",
                ));
            }
        }
        Ok(())
    }

    pub(crate) fn assert_perception_episode_replay_allowed(
        &self,
        source: &PerceptionEpisodeSourceRef,
    ) -> Result<PerceptionEpisodeEvidenceV1> {
        assert_perception_episode_replay_allowed_with_reader(source, &mut |ns, key| {
            self.read_single_json_doc_by_key(ns, key)
        })
    }

    pub(super) fn plan_perception_source_fence_records(
        &self,
        candidates: impl IntoIterator<Item = PerceptionSourceFenceV1>,
    ) -> Result<(Vec<StoreMutation>, Vec<StoreJsonPrecondition>)> {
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
            let prior_value = self
                .read_json_docs_by_keys(
                    PERCEPTION_SOURCE_FENCE_NAMESPACE,
                    std::slice::from_ref(&key),
                )?
                .into_iter()
                .next()
                .map(|document| document.value);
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
                Some(value) => StoreJsonPrecondition::Exact {
                    namespace: PERCEPTION_SOURCE_FENCE_NAMESPACE.into(),
                    key: key.clone(),
                    value,
                },
                None => StoreJsonPrecondition::Absent {
                    namespace: PERCEPTION_SOURCE_FENCE_NAMESPACE.into(),
                    key: key.clone(),
                },
            });
            mutations.push(StoreMutation::put_json(
                PERCEPTION_SOURCE_FENCE_NAMESPACE,
                key,
                bm_core::compact_runtime::json::to_value(candidate)
                    .map_err(|error| invalid(error.to_string()))?,
                MemoryStoreEventKind::MemoryControl,
            ));
        }
        Ok((mutations, preconditions))
    }

    pub(crate) fn plan_perception_source_fence_for_withdrawal(
        &self,
        sources: &[PerceptionEpisodeSourceRef],
        now_secs: u64,
    ) -> Result<(Vec<StoreMutation>, Vec<StoreJsonPrecondition>)> {
        let candidates = sources
            .iter()
            .map(|source| PerceptionSourceFenceV1::from_episode_source(source, now_secs))
            .collect::<Result<Vec<_>>>()?;
        self.plan_perception_source_fence_records(candidates)
    }

    /// Persist a host permission/source withdrawal even when no episode was
    /// retained. A subsequent Runtime must use a strictly newer tuple.
    pub(crate) fn advance_perception_source_fence(
        &self,
        scope: &PerceptionScope,
        source: &PerceptionSourceKey,
        revoke_epoch: u64,
        event_scope: StoreEventScope,
        transaction_id: String,
        now_secs: u64,
    ) -> Result<Option<StoreMutationBatchReport>> {
        self.advance_perception_source_fences(
            &[(scope.clone(), source.clone(), revoke_epoch)],
            event_scope,
            transaction_id,
            now_secs,
        )
    }

    pub(crate) fn advance_perception_source_fences(
        &self,
        sources: &[(PerceptionScope, PerceptionSourceKey, u64)],
        event_scope: StoreEventScope,
        transaction_id: String,
        now_secs: u64,
    ) -> Result<Option<StoreMutationBatchReport>> {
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
        let (mutations, preconditions) = self.plan_perception_source_fence_records(candidates)?;
        if mutations.is_empty() {
            return Ok(None);
        }
        let batch = StoreMutationBatch {
            transaction_id,
            operation: "perception_source_withdraw".into(),
            scope: event_scope,
            mutations,
        };
        let budget = self.current_runtime_budget(now_secs);
        self.commit_governed_memory_transaction_with_runtime_budget_at(
            batch,
            &preconditions,
            &budget,
            now_secs,
        )
        .map(Some)
    }
    pub(super) fn load_perception_root_for_update(
        &self,
        changed: &mut BTreeMap<String, (PerceptionSourceDependentsRootV1, serde_json::Value)>,
        source: &PerceptionEpisodeSourceRef,
    ) -> Result<String> {
        let key = perception_episode_storage_key(
            &source.memory_space_id,
            &source.subject_id,
            &source.source,
            &source.episode_id,
        )?;
        if !changed.contains_key(&key) {
            let doc = self
                .read_json_docs_by_keys(
                    PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE,
                    std::slice::from_ref(&key),
                )?
                .into_iter()
                .next()
                .ok_or_else(|| invalid("visual source dependents root is missing"))?;
            let root: PerceptionSourceDependentsRootV1 =
                bm_core::compact_runtime::json::from_value_ref(&doc.value)
                    .map_err(|error| invalid(error.to_string()))?;
            root.validate_contract()?;
            if root.source != *source {
                return Err(invalid("visual source dependents root differs from source"));
            }
            changed.insert(key.clone(), (root, doc.value));
        }
        Ok(key)
    }

    pub(crate) fn plan_perception_long_term_root_edges(
        &self,
        mutations: &[StoreMutation],
    ) -> Result<(Vec<StoreMutation>, Vec<StoreJsonPrecondition>)> {
        self.plan_perception_transcript_withdrawal(&[], mutations)
    }

    pub(crate) fn plan_perception_transcript_withdrawal(
        &self,
        changed_records: &[(TranscriptTurnRecord, TranscriptTurnRecord)],
        material_mutations: &[StoreMutation],
    ) -> Result<(Vec<StoreMutation>, Vec<StoreJsonPrecondition>)> {
        let mut changed =
            BTreeMap::<String, (PerceptionSourceDependentsRootV1, serde_json::Value)>::new();
        for (before, after) in changed_records {
            if !after.perception_source_uses.is_empty() {
                continue;
            }
            let owner_key = bm_core::memory::TranscriptTurnHeader::storage_key_for(
                &before.key,
                &before.subject,
                &before.turn_id,
            );
            let before_digest =
                bm_core::memory::CanonicalTurnCommitmentV1::from_turn_record(before)?
                    .perception_dependent_digest(before.lifecycle_state)?;
            for use_ref in &before.perception_source_uses {
                let source = &use_ref.source;
                let key = self.load_perception_root_for_update(&mut changed, source)?;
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
        }
        for mutation in material_mutations {
            let (namespace, owner_key, material, inserting) = match mutation {
                StoreMutation::PutJson {
                    namespace,
                    key,
                    value,
                    ..
                } if namespace == crate::store_internal::LONG_TERM_VERSION_MATERIAL_NAMESPACE => (
                    namespace,
                    key,
                    bm_core::compact_runtime::json::from_value_ref::<
                        bm_core::memory::LongTermMemoryVersionMaterial,
                    >(value)
                    .map_err(|error| invalid(error.to_string()))?,
                    true,
                ),
                StoreMutation::DeleteJson { namespace, key, .. }
                    if namespace == crate::store_internal::LONG_TERM_VERSION_MATERIAL_NAMESPACE =>
                {
                    let value = self
                        .read_json_docs_by_keys(namespace, std::slice::from_ref(key))?
                        .into_iter()
                        .next()
                        .ok_or_else(|| invalid("deleted visual material is missing"))?
                        .value;
                    (
                        namespace,
                        key,
                        bm_core::compact_runtime::json::from_value::<
                            bm_core::memory::LongTermMemoryVersionMaterial,
                        >(value)
                        .map_err(|error| invalid(error.to_string()))?,
                        false,
                    )
                }
                _ => continue,
            };
            let _ = namespace;
            for source in &material.governed_content.perception_sources {
                let key = self.load_perception_root_for_update(&mut changed, source)?;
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
        let mut mutations = Vec::new();
        let mut preconditions = Vec::new();
        for (key, (root, before)) in changed {
            let next = PerceptionSourceDependentsRootV1::new(root.source, root.edges)?;
            preconditions.push(StoreJsonPrecondition::Exact {
                namespace: PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE.into(),
                key: key.clone(),
                value: before,
            });
            mutations.push(StoreMutation::PutJson {
                namespace: PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE.into(),
                key: key.clone(),
                value: bm_core::compact_runtime::json::to_value(next)
                    .map_err(|error| invalid(error.to_string()))?,
                event_kind: MemoryStoreEventKind::MemoryControl,
                plane: "perception_source_dependents".into(),
                record_key: key,
            });
        }
        Ok((mutations, preconditions))
    }

    /// Fail-closed guard for the legacy free-text maintenance entry point.
    /// The key is intentionally opaque, so every typed taint in this local
    /// namespace is checked before a session is declared free of visual input.
    pub(crate) fn has_perception_taint_in_session(
        &self,
        memory_space_id: &str,
        subject_id: &str,
        subject_incarnation: u64,
        session_id: &str,
    ) -> Result<bool> {
        for document in self.read_json_namespace(PERCEPTION_TURN_TAINT_NAMESPACE)? {
            let taint: PerceptionTurnTaintV1 =
                bm_core::compact_runtime::json::from_value(document.value)
                    .map_err(|error| invalid(error.to_string()))?;
            taint.validate_contract()?;
            if taint.key()? != document.key {
                return Err(invalid("perception taint owner key mismatch"));
            }
            if taint.memory_space_id == memory_space_id
                && taint.subject_id == subject_id
                && taint.subject_incarnation == subject_incarnation
                && taint.session_id == session_id
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub(crate) fn has_other_perception_taint_in_session(
        &self,
        memory_space_id: &str,
        subject_id: &str,
        subject_incarnation: u64,
        session_id: &str,
        except_turn_id: &str,
    ) -> Result<bool> {
        require_nonempty(except_turn_id, "except_turn_id")?;
        for document in self.read_json_namespace(PERCEPTION_TURN_TAINT_NAMESPACE)? {
            let taint: PerceptionTurnTaintV1 =
                bm_core::compact_runtime::json::from_value(document.value)
                    .map_err(|error| invalid(error.to_string()))?;
            taint.validate_contract()?;
            if taint.key()? != document.key {
                return Err(invalid("perception taint owner key mismatch"));
            }
            if taint.memory_space_id == memory_space_id
                && taint.subject_id == subject_id
                && taint.subject_incarnation == subject_incarnation
                && taint.session_id == session_id
                && taint.turn_id != except_turn_id
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub(crate) fn read_perception_turn_taint(
        &self,
        memory_space_id: &str,
        subject_id: &str,
        subject_incarnation: u64,
        session_id: &str,
        turn_id: &str,
    ) -> Result<Option<PerceptionTurnTaintV1>> {
        let key = perception_turn_taint_key(
            memory_space_id,
            subject_id,
            subject_incarnation,
            session_id,
            turn_id,
        )?;
        self.read_json_docs_by_keys(PERCEPTION_TURN_TAINT_NAMESPACE, &[key])?
            .into_iter()
            .next()
            .map(|doc| {
                let taint: PerceptionTurnTaintV1 =
                    bm_core::compact_runtime::json::from_value(doc.value)
                        .map_err(|error| invalid(error.to_string()))?;
                taint.validate_contract()?;
                if taint.key()? != doc.key {
                    return Err(invalid("perception taint owner key mismatch"));
                }
                Ok(taint)
            })
            .transpose()
    }

    pub(crate) fn mark_perception_turn_taint(
        &self,
        scope: &PerceptionScope,
        input: PerceptionTurnTaintInput<'_>,
        event_scope: StoreEventScope,
        now_secs: u64,
    ) -> Result<PerceptionTurnTaintV1> {
        scope.validate_contract()?;
        if event_scope.memory_space_id != scope.memory_space_id
            || event_scope.subject_id != scope.subject_id
            || now_secs == 0
        {
            return Err(invalid("turn taint scope or time differs from Store owner"));
        }
        let turn_id = scope
            .turn_id
            .as_deref()
            .ok_or_else(|| invalid("turn taint requires a bound turn_id"))?;
        let key = perception_turn_taint_key(
            &scope.memory_space_id,
            &scope.subject_id,
            input.source.subject_incarnation,
            &scope.session_id,
            turn_id,
        )?;
        let commitment =
            perception_source_commitment(input.source, input.input_id, input.revoke_epoch)?;
        let before = self
            .read_json_docs_by_keys(PERCEPTION_TURN_TAINT_NAMESPACE, std::slice::from_ref(&key))?
            .into_iter()
            .next()
            .map(|doc| doc.value);
        let mut taint = if let Some(value) = &before {
            let old: PerceptionTurnTaintV1 = bm_core::compact_runtime::json::from_value_ref(value)
                .map_err(|error| invalid(error.to_string()))?;
            old.validate_contract()?;
            if old.memory_space_id != scope.memory_space_id
                || old.subject_id != scope.subject_id
                || old.subject_incarnation != input.source.subject_incarnation
                || old.session_id != scope.session_id
                || old.turn_id != turn_id
            {
                return Err(invalid("turn taint owner differs from current scope"));
            }
            old
        } else {
            PerceptionTurnTaintV1 {
                subject_incarnation: input.source.subject_incarnation,
                schema_version: PERCEPTION_EPISODE_SCHEMA_VERSION,
                memory_space_id: scope.memory_space_id.clone(),
                subject_id: scope.subject_id.clone(),
                session_id: scope.session_id.clone(),
                turn_id: turn_id.to_string(),
                source_commitments: Vec::new(),
                retention_ceiling: input.retention_ceiling,
                first_seen_at_unix_secs: now_secs,
                updated_at_unix_secs: now_secs,
            }
        };
        if !taint.source_commitments.contains(&commitment) {
            taint.source_commitments.push(commitment.clone());
            taint.source_commitments.compact_sort();
        }
        taint.retention_ceiling = taint.retention_ceiling.min(input.retention_ceiling);
        taint.updated_at_unix_secs = now_secs.max(taint.updated_at_unix_secs);
        taint.validate_contract()?;
        let value = bm_core::compact_runtime::json::to_value(&taint)
            .map_err(|error| invalid(error.to_string()))?;
        if before.as_ref() == Some(&value) {
            return Ok(taint);
        }
        let precondition = match before {
            Some(value) => StoreJsonPrecondition::Exact {
                namespace: PERCEPTION_TURN_TAINT_NAMESPACE.into(),
                key: key.clone(),
                value,
            },
            None => StoreJsonPrecondition::Absent {
                namespace: PERCEPTION_TURN_TAINT_NAMESPACE.into(),
                key: key.clone(),
            },
        };
        let transaction_id = format!(
            "perception-taint:{:x}",
            Sha256::digest(
                bm_core::compact_runtime::json::to_vec(&(
                    key.as_str(),
                    commitment.as_str(),
                    now_secs
                ))
                .map_err(|error| invalid(error.to_string()))?
            )
        );
        let batch = StoreMutationBatch {
            transaction_id,
            operation: "perception_turn_taint".into(),
            scope: event_scope,
            mutations: vec![StoreMutation::put_json(
                PERCEPTION_TURN_TAINT_NAMESPACE,
                key,
                value,
                MemoryStoreEventKind::MemoryControl,
            )],
        };
        let budget = self.current_runtime_budget(now_secs);
        self.commit_governed_memory_transaction_with_runtime_budget_at(
            batch,
            &[precondition],
            &budget,
            now_secs,
        )?;
        Ok(taint)
    }

    /// Monotonically tightens an existing persisted turn taint record to
    /// `CurrentTurn` without mutating `source_commitments` or creating rows for
    /// visual-free turns. Returns `Ok(true)` iff a row was downgraded.
    pub(crate) fn downgrade_perception_turn_taint_to_current_turn(
        &self,
        scope: &PerceptionScope,
        subject_incarnation: u64,
        event_scope: StoreEventScope,
        now_secs: u64,
    ) -> Result<bool> {
        scope.validate_contract()?;
        if event_scope.memory_space_id != scope.memory_space_id
            || event_scope.subject_id != scope.subject_id
            || subject_incarnation == 0
            || now_secs == 0
        {
            return Err(invalid("turn taint downgrade scope or time is invalid"));
        }
        let turn_id = scope
            .turn_id
            .as_deref()
            .ok_or_else(|| invalid("turn taint downgrade requires a bound turn_id"))?;
        let key = perception_turn_taint_key(
            &scope.memory_space_id,
            &scope.subject_id,
            subject_incarnation,
            &scope.session_id,
            turn_id,
        )?;
        let Some(before) = self
            .read_json_docs_by_keys(PERCEPTION_TURN_TAINT_NAMESPACE, std::slice::from_ref(&key))?
            .into_iter()
            .next()
            .map(|doc| doc.value)
        else {
            return Ok(false);
        };
        let old: PerceptionTurnTaintV1 = bm_core::compact_runtime::json::from_value_ref(&before)
            .map_err(|error| invalid(error.to_string()))?;
        old.validate_contract()?;
        if old.memory_space_id != scope.memory_space_id
            || old.subject_id != scope.subject_id
            || old.subject_incarnation != subject_incarnation
            || old.session_id != scope.session_id
            || old.turn_id != turn_id
        {
            return Err(invalid("turn taint owner differs from current scope"));
        }
        if old.retention_ceiling == PerceptionRetentionCeiling::CurrentTurn {
            return Ok(false);
        }
        let mut taint = old;
        taint.retention_ceiling = PerceptionRetentionCeiling::CurrentTurn;
        taint.updated_at_unix_secs = now_secs.max(taint.updated_at_unix_secs);
        taint.validate_contract()?;
        let value = bm_core::compact_runtime::json::to_value(&taint)
            .map_err(|error| invalid(error.to_string()))?;
        let precondition = StoreJsonPrecondition::Exact {
            namespace: PERCEPTION_TURN_TAINT_NAMESPACE.into(),
            key: key.clone(),
            value: before,
        };
        let transaction_id = format!(
            "perception-taint-downgrade:{:x}",
            Sha256::digest(
                bm_core::compact_runtime::json::to_vec(&(
                    key.as_str(),
                    taint.updated_at_unix_secs,
                    taint.source_commitments.len()
                ))
                .map_err(|error| invalid(error.to_string()))?
            )
        );
        let batch = StoreMutationBatch {
            transaction_id,
            operation: "perception_turn_taint_downgrade".into(),
            scope: event_scope,
            mutations: vec![StoreMutation::put_json(
                PERCEPTION_TURN_TAINT_NAMESPACE,
                key,
                value,
                MemoryStoreEventKind::MemoryControl,
            )],
        };
        let admission_now = super::super::platform::current_unix_secs();
        let budget = crate::RuntimeBudgetLease::active_report(&self.runtime_budget_authority())
            .unwrap_or_else(|| self.current_runtime_budget(admission_now));
        self.commit_governed_memory_transaction_with_runtime_budget_at(
            batch,
            &[precondition],
            &budget,
            admission_now,
        )?;
        Ok(true)
    }

    pub(crate) fn persist_perception_episode(
        &self,
        episode: PerceptionEpisodeEvidenceV1,
        media_bytes: Option<std::sync::Arc<[u8]>>,
        event_scope: StoreEventScope,
        transaction_id: String,
        now_secs: u64,
    ) -> Result<(StoreMutationBatchReport, PerceptionEpisodeSourceRef)> {
        episode.validate_contract()?;
        let source_ref = episode.source_ref()?;
        let key = episode.key()?;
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
        let dependents = PerceptionSourceDependentsRootV1::new(source_ref.clone(), media_edges)?;
        let historical = historical_authorization_for_new_episode(self, &episode)?;
        let mut mutations = vec![
            StoreMutation::put_json(
                PERCEPTION_EPISODE_NAMESPACE,
                key.clone(),
                value,
                MemoryStoreEventKind::MemoryWrite,
            ),
            StoreMutation::put_json(
                PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE,
                key.clone(),
                bm_core::compact_runtime::json::to_value(&dependents)
                    .map_err(|error| invalid(error.to_string()))?,
                MemoryStoreEventKind::MemoryWrite,
            ),
            StoreMutation::put_json(
                PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE,
                key.clone(),
                bm_core::compact_runtime::json::to_value(historical)
                    .map_err(|error| invalid(error.to_string()))?,
                MemoryStoreEventKind::MemoryWrite,
            ),
        ];
        let mut blob_preconditions = Vec::new();
        match (&episode.media, media_bytes) {
            (Some(media), Some(bytes)) => {
                if bytes.len() != media.byte_len
                    || format!("sha256:{:x}", Sha256::digest(bytes.as_ref())) != media.sha256
                {
                    return Err(invalid("persisted media differs from owner digest"));
                }
                mutations.push(StoreMutation::put_blob(
                    PERCEPTION_MEDIA_NAMESPACE,
                    media.key.clone(),
                    bytes.to_vec(),
                    MemoryStoreEventKind::MemoryWrite,
                ));
                blob_preconditions.push(StoreBlobPrecondition::Absent {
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
            self.plan_perception_source_episode_count_delta(&mutations)?;
        mutations.extend(count_mutations);
        let batch = StoreMutationBatch {
            transaction_id,
            operation: "perception_episode_persist".into(),
            scope: event_scope,
            mutations,
        };
        let mut preconditions = vec![
            StoreJsonPrecondition::Absent {
                namespace: PERCEPTION_EPISODE_NAMESPACE.into(),
                key: key.clone(),
            },
            StoreJsonPrecondition::Absent {
                namespace: PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE.into(),
                key: key.clone(),
            },
            StoreJsonPrecondition::Absent {
                namespace: PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE.into(),
                key: key.clone(),
            },
            StoreJsonPrecondition::Absent {
                namespace: PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE.into(),
                key,
            },
        ];
        preconditions.extend(count_preconditions);
        let budget = self.current_runtime_budget(now_secs);
        let report = self
            .commit_governed_memory_transaction_with_blob_preconditions_and_runtime_budget_at(
                batch,
                &preconditions,
                &blob_preconditions,
                &budget,
                now_secs,
            )?;
        Ok((report, source_ref))
    }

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
        let active =
            self.read_json_docs_by_keys(PERCEPTION_EPISODE_NAMESPACE, std::slice::from_ref(&key))?;
        let Some(document) = active.into_iter().next() else {
            let tombstones =
                self.read_json_docs_by_keys(PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE, &[key])?;
            if let Some(document) = tombstones.into_iter().next() {
                let tombstone: PerceptionEpisodeTombstoneV1 =
                    bm_core::compact_runtime::json::from_value(document.value)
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
            bm_core::compact_runtime::json::from_value_ref(&document.value)
                .map_err(|error| invalid(error.to_string()))?;
        if episode.source_ref()? != *source_ref {
            return Err(invalid("episode source differs from requested withdrawal"));
        }
        let roots = self.read_json_docs_by_keys(
            PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE,
            std::slice::from_ref(&key),
        )?;
        let root_doc = roots
            .into_iter()
            .next()
            .ok_or_else(|| invalid("episode dependents root is missing"))?;
        let root: PerceptionSourceDependentsRootV1 =
            bm_core::compact_runtime::json::from_value_ref(&root_doc.value)
                .map_err(|error| invalid(error.to_string()))?;
        root.validate_contract()?;
        if root.source != *source_ref {
            return Err(invalid(
                "episode dependents differ from requested withdrawal",
            ));
        }
        let historical_doc = self
            .read_json_docs_by_keys(
                PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE,
                std::slice::from_ref(&key),
            )?
            .into_iter()
            .next()
            .ok_or_else(|| invalid("episode historical authorization is missing"))?;
        let historical: PerceptionHistoricalAuthorizationV1 =
            bm_core::compact_runtime::json::from_value_ref(&historical_doc.value)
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
            StoreMutation::delete_json(
                PERCEPTION_EPISODE_NAMESPACE,
                key.clone(),
                MemoryStoreEventKind::MemoryDelete,
            ),
            StoreMutation::put_json(
                PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE,
                key.clone(),
                bm_core::compact_runtime::json::to_value(&tombstone)
                    .map_err(|error| invalid(error.to_string()))?,
                MemoryStoreEventKind::MemoryDelete,
            ),
            StoreMutation::delete_json(
                PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE,
                key.clone(),
                MemoryStoreEventKind::MemoryDelete,
            ),
            StoreMutation::delete_json(
                PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE,
                key.clone(),
                MemoryStoreEventKind::MemoryDelete,
            ),
        ];
        let mut blob_preconditions = Vec::new();
        if let Some(media) = &episode.media {
            mutations.push(StoreMutation::delete_blob(
                PERCEPTION_MEDIA_NAMESPACE,
                media.key.clone(),
                MemoryStoreEventKind::MemoryDelete,
            ));
            blob_preconditions.push(StoreBlobPrecondition::ExactDigest {
                namespace: PERCEPTION_MEDIA_NAMESPACE.into(),
                key: media.key.clone(),
                content_digest: media.sha256.clone(),
            });
        }
        let preconditions = vec![
            StoreJsonPrecondition::Exact {
                namespace: PERCEPTION_EPISODE_NAMESPACE.into(),
                key: key.clone(),
                value: document.value,
            },
            StoreJsonPrecondition::Absent {
                namespace: PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE.into(),
                key: key.clone(),
            },
            StoreJsonPrecondition::Exact {
                namespace: PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE.into(),
                key: key.clone(),
                value: root_doc.value,
            },
            StoreJsonPrecondition::Exact {
                namespace: PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE.into(),
                key,
                value: historical_doc.value,
            },
        ];
        Ok(Some(PerceptionEpisodeDeletionPlan {
            dependents: root,
            mutations,
            preconditions,
            blob_preconditions,
        }))
    }
}

pub(crate) fn broad_visual_retention_blocked_with_reader(
    memory_space_id: &str,
    subject_id: &str,
    now_secs: u64,
    max_entries: usize,
    read_json: &mut dyn FnMut(&str, &str) -> Result<Option<serde_json::Value>>,
) -> Result<bool> {
    use crate::store_internal::schema::{
        control_plane_scope_manifest_key, ControlPlaneScopeManifest,
        CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE,
    };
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
    let mut state = BackendTransactionState::default();
    state
        .json
        .insert((CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE.into(), key), value);
    for entry in manifest
        .entries
        .iter()
        .filter(|entry| entry.namespace == bm_core::memory::LONG_TERM_GOVERNANCE_POLICY_NAMESPACE)
    {
        let entry_value = read_json(&entry.namespace, &entry.key)?
            .ok_or_else(|| invalid("visual policy manifest owner is missing"))?;
        state
            .json
            .insert((entry.namespace.clone(), entry.key.clone()), entry_value);
    }
    broad_visual_retention_blocked_by_policy(&state, memory_space_id, subject_id, now_secs)
}

pub(crate) fn perception_policy_manifest_precondition_with_reader(
    memory_space_id: &str,
    max_entries: usize,
    read_json: &mut dyn FnMut(&str, &str) -> Result<Option<serde_json::Value>>,
) -> Result<StoreJsonPrecondition> {
    use crate::store_internal::schema::{
        control_plane_scope_manifest_key, ControlPlaneScopeManifest,
        CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE,
    };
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
            Ok(StoreJsonPrecondition::Exact {
                namespace: CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE.into(),
                key,
                value,
            })
        }
        None => Ok(StoreJsonPrecondition::Absent {
            namespace: CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE.into(),
            key,
        }),
    }
}

pub(crate) fn assert_perception_episode_replay_allowed_with_reader(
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
    let historical_value = read_json(PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE, &key)?
        .ok_or_else(|| invalid("replayed episode lacks historical authorization"))?;
    let historical: PerceptionHistoricalAuthorizationV1 =
        bm_core::compact_runtime::json::from_value(historical_value)
            .map_err(|error| invalid(error.to_string()))?;
    historical.validate_episode(&episode)?;
    let root_value = read_json(PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE, &key)?
        .ok_or_else(|| invalid("replayed episode lacks dependents root"))?;
    let root: PerceptionSourceDependentsRootV1 =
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
