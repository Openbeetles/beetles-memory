#![allow(unused_imports)]
use super::*;

impl MemoryRuntime {
    pub(crate) fn validate_visual_source_owner(&self, source: &PerceptionSourceKey) -> Result<()> {
        if self
            .subject_registry()
            .active_ref(self.subject_id())?
            .incarnation
            != source.subject_incarnation
        {
            return Err(invalid(
                "visual source belongs to another subject incarnation",
            ));
        }
        Ok(())
    }

    pub(super) fn assert_visual_source_live(
        &self,
        scope: &PerceptionScope,
        source: &PerceptionSourceKey,
        revoke_epoch: u64,
    ) -> Result<()> {
        self.config
            .store_platform
            .as_ref()
            .ok_or_else(|| invalid("visual source generation check requires the Store"))?
            .assert_perception_source_live(scope, source, revoke_epoch)
    }

    pub(super) fn assert_visual_source_authorized(
        &self,
        scope: &PerceptionScope,
        source: &PerceptionSourceKey,
        kind: PerceptionSourceKind,
        revoke_epoch: u64,
        authorization_generation: u64,
        retention: PerceptionRetentionCeiling,
    ) -> Result<()> {
        if authorization_generation == 0 {
            if kind == PerceptionSourceKind::HostVisualObservation
                && retention == PerceptionRetentionCeiling::CurrentTurn
            {
                return self.assert_visual_source_live(scope, source, revoke_epoch);
            }
            return Err(invalid("visual use lacks durable source authorization"));
        }
        self.config
            .store_platform
            .as_ref()
            .ok_or_else(|| invalid("visual source authorization requires the Store"))?
            .assert_perception_source_authorized(
                scope,
                source,
                kind,
                revoke_epoch,
                authorization_generation,
                retention,
            )
    }

    /// Registers the host's exact consent/attachment/audio boundary before
    /// media admission. This is host-attested evidence, not Provider proof.
    pub fn authorize_visual_source(
        &self,
        handle: &PerceptionHostHandle,
        authorization: VisualSourceAuthorization,
    ) -> Result<()> {
        self.ensure_visual_sdk_profile()?;
        self.validate_visual_source_owner(&authorization.source_key)?;
        let scope = self.visual_authorization_scope(
            authorization
                .user_attachment
                .as_ref()
                .map(|binding| binding.turn_id.as_str()),
        );
        let _gate = self.perception.lock_mutation_gate()?;
        let identity = {
            let state = self.perception_state_raw()?;
            state.plan_authorize_source(handle, &authorization)?
        };
        let transaction_id = format!(
            "visual-authorize:sha256:{:x}",
            Sha256::digest(
                bm_core::compact_runtime::json::to_vec(&(
                    &authorization.source_key,
                    authorization.revoke_epoch,
                    authorization.authorization_generation,
                    authorization.retention_ceiling,
                ))
                .map_err(|error| invalid(error.to_string()))?
            )
        );
        self.config
            .store_platform
            .as_ref()
            .ok_or_else(|| invalid("visual authorization requires the Store"))?
            .register_perception_source_authorization(
                &scope,
                &authorization.source_key,
                authorization.source_kind,
                authorization.revoke_epoch,
                authorization.authorization_generation,
                authorization.retention_ceiling,
                authorization.user_consent_attested,
                self.visual_event_scope(),
                transaction_id,
                self.config.clock.now_secs(),
            )?;
        self.perception_state_raw()?
            .apply_authorize_source(identity, authorization);
        Ok(())
    }

    pub(super) fn visual_authorization_scope(&self, turn_id: Option<&str>) -> PerceptionScope {
        PerceptionScope {
            memory_space_id: self.config.memory_space_id.clone(),
            subject_id: self.config.subject_id.clone(),
            relationship_id: self
                .config
                .scoped_runtime
                .relationship_scope
                .as_ref()
                .map(|relationship| relationship.relationship_id.clone()),
            session_id: self.config.scope.conversation_id_or_chat_id().to_string(),
            turn_id: turn_id.map(str::to_string),
            step_id: None,
        }
    }

    pub(super) fn visual_event_scope(&self) -> StoreEventScope {
        StoreEventScope::new(
            self.config.identity.agent_id.clone(),
            self.config.identity.owner_id.clone(),
            self.config.scope.channel.clone(),
            self.config.scope.chat_id.clone(),
        )
        .with_memory_space(self.config.memory_space_id.clone())
        .with_subject(self.config.subject_id.clone())
        .with_conversation(self.config.scope.conversation_id_or_chat_id().to_string())
    }

    pub(crate) fn verify_visual_user_attachments(&self, turn: &CanonicalTurnDelta) -> Result<()> {
        let state = self.perception_state_raw()?;
        let Some(taints) = state.tainted_turns.get(&turn.turn_id) else {
            return Ok(());
        };
        for taint in taints.iter().filter(|taint| {
            taint.source_kind == PerceptionSourceKind::HumanUserSharedMedia && !taint.revoked
        }) {
            let grant = state
                .source_authorizations
                .get(&SourceIdentity::from_key(&taint.source_key))
                .ok_or_else(|| invalid("user visual attachment authorization disappeared"))?;
            let binding = grant
                .user_attachment
                .as_ref()
                .ok_or_else(|| invalid("user visual attachment binding disappeared"))?;
            if binding.turn_id != turn.turn_id
                || turn.input_messages.get(binding.input_message_index)
                    != Some(&binding.user_message)
            {
                return Err(invalid(
                    "visual attachment is not in the canonical user turn",
                ));
            }
        }
        Ok(())
    }

    pub(super) fn cross_relationship_user_visual_owner(
        &self,
        source: &PerceptionEpisodeSourceRef,
        owner: &PerceptionReplayOwnerV1,
    ) -> Result<bool> {
        let PerceptionReplayOwnerV1::LongTermMemory {
            owner_id,
            owner_revision,
        } = owner
        else {
            return Ok(false);
        };
        let owner_ref =
            GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, owner_id.clone());
        let material_key = bm_core::memory::long_term_version_material_key(
            &source.memory_space_id,
            &source.memory_space_id,
            &owner_ref,
            *owner_revision,
        )?;
        let store = self
            .config
            .store_platform
            .as_ref()
            .ok_or_else(|| invalid("visual replay requires Store"))?;
        let Some(document) = store
            .read_json_docs_by_keys(
                crate::store_internal::schema::LONG_TERM_VERSION_MATERIAL_NAMESPACE,
                &[material_key],
            )?
            .into_iter()
            .next()
        else {
            return Ok(false);
        };
        let material: LongTermMemoryVersionMaterial =
            bm_core::compact_runtime::json::from_value(document.value)
                .map_err(|_| invalid("visual replay long-term owner is malformed"))?;
        Ok(material.validate_contract().accepted
            && material.memory_space_id == source.memory_space_id
            && material.owner_ref == owner_ref
            && material.owner_revision == *owner_revision
            && material.governed_content.source_scope == LongTermMemorySourceScope::User
            && material
                .governed_content
                .perception_sources
                .contains(source))
    }

    pub(crate) fn record_visual_projection_replay(
        &self,
        turn_id: &str,
        recent: &[SessionMessageReplayLineage],
        long_term: &[LongTermVisualReplayLineage],
        ephemeral_source_keys: &[PerceptionSourceKey],
        subject_visual_sources: &[PerceptionEpisodeSourceRef],
    ) -> Result<()> {
        if !self.visual_sdk_profile_supported() {
            return Ok(());
        }
        valid_id(turn_id, "turn_id")?;
        let mut uses = Vec::<VisualReplayUse>::new();
        for message in recent {
            if message.perception_sources.is_empty() {
                continue;
            }
            let reference = message
                .transcript_ref
                .as_ref()
                .ok_or_else(|| invalid("visual replay message has no transcript owner"))?;
            for source in &message.perception_sources {
                uses.push(VisualReplayUse {
                    source: source.clone(),
                    owner: PerceptionReplayOwnerV1::TranscriptMessage {
                        reference: reference.clone(),
                    },
                });
            }
        }
        for owner in long_term {
            for source in &owner.perception_sources {
                uses.push(VisualReplayUse {
                    source: source.clone(),
                    owner: PerceptionReplayOwnerV1::LongTermMemory {
                        owner_id: owner.owner_id.clone(),
                        owner_revision: owner.owner_revision,
                    },
                });
            }
        }
        uses.compact_sort();
        uses.dedup_by(|left, right| left.source == right.source);
        if uses.is_empty() && ephemeral_source_keys.is_empty() && subject_visual_sources.is_empty()
        {
            return Ok(());
        }
        for use_ in &uses {
            use_.source.validate_contract()?;
            if use_.source.memory_space_id != self.config.memory_space_id
                || use_.source.subject_id != self.config.subject_id
            {
                return Err(invalid("visual replay source escapes the mounted subject"));
            }
            let mounted_relationship = self
                .config
                .scoped_runtime
                .relationship_scope
                .as_ref()
                .map(|relationship| relationship.relationship_id.as_str());
            if use_.source.relationship_id.as_deref() != mounted_relationship
                && !self.cross_relationship_user_visual_owner(&use_.source, &use_.owner)?
            {
                return Err(invalid(
                    "visual replay source escapes the mounted relationship",
                ));
            }
            self.config
                .store_platform
                .as_ref()
                .ok_or_else(|| invalid("visual replay requires Store"))?
                .assert_perception_episode_replay_allowed(&use_.source)?;
            let scope = self.visual_authorization_scope(Some(turn_id));
            self.mark_visual_turn_taint(
                &scope,
                &use_.source.source,
                &use_.source.episode_id,
                use_.source.revoke_epoch,
                PerceptionRetentionCeiling::DurableSemantic,
                self.config.clock.now_secs(),
            )?;
        }
        for source in subject_visual_sources {
            source.validate_contract()?;
            if source.memory_space_id != self.config.memory_space_id
                || source.subject_id != self.config.subject_id
            {
                return Err(invalid("Soul visual source escapes mounted subject"));
            }
            let scope = self.visual_authorization_scope(Some(turn_id));
            self.mark_visual_turn_taint(
                &scope,
                &source.source,
                &source.episode_id,
                source.revoke_epoch,
                PerceptionRetentionCeiling::CurrentTurn,
                self.config.clock.now_secs(),
            )?;
        }
        if !ephemeral_source_keys.is_empty() && self.config.store_platform.is_some() {
            let mut sorted_ephemeral = ephemeral_source_keys.to_vec();
            sorted_ephemeral.compact_sort_by(|left, right| {
                (
                    &left.host_id,
                    &left.device_id,
                    &left.source_id,
                    left.source_generation,
                    left.subject_incarnation,
                )
                    .cmp(&(
                        &right.host_id,
                        &right.device_id,
                        &right.source_id,
                        right.source_generation,
                        right.subject_incarnation,
                    ))
            });
            sorted_ephemeral.dedup();
            let digest = format!(
                "sha256:{:x}",
                Sha256::digest(
                    bm_core::compact_runtime::json::to_vec(&sorted_ephemeral)
                        .map_err(|error| invalid(error.to_string()))?
                )
            );
            let active_incarnation = self
                .config
                .subject_registry
                .active_ref(self.subject_id())?
                .incarnation;
            let folded_key = PerceptionSourceKey {
                subject_incarnation: active_incarnation,
                host_id: "ephemeral_session_replay".into(),
                device_id: None,
                source_id: digest,
                source_generation: 1,
            };
            let scope = self.visual_authorization_scope(Some(turn_id));
            self.mark_visual_turn_taint(
                &scope,
                &folded_key,
                "ephemeral_session_replay",
                0,
                PerceptionRetentionCeiling::CurrentTurn,
                self.config.clock.now_secs().max(1),
            )?;
        }
        let now_secs = self.config.clock.now_secs();
        let mut state = self.perception_state_with_budget()?;
        let max_turns = state.budget.max_tracked_turns;
        let ttl_secs = state.budget.turn_state_ttl_secs;
        let (slot, _) = state
            .replay_receipts
            .get_or_insert_default_bounded(turn_id, now_secs, max_turns, ttl_secs);
        let Some(receipt) = slot else {
            return Ok(());
        };
        receipt.ephemeral_context_present |= !ephemeral_source_keys.is_empty();
        receipt.subject_visual_unresolved |= !subject_visual_sources.is_empty();
        receipt
            .unresolved_subject_sources
            .extend_from_slice(subject_visual_sources);
        receipt.unresolved_subject_sources.compact_sort();
        receipt.unresolved_subject_sources.dedup();
        receipt
            .ephemeral_source_keys
            .extend_from_slice(ephemeral_source_keys);
        receipt
            .ephemeral_source_keys
            .compact_sort_by(|left, right| {
                (
                    &left.host_id,
                    &left.device_id,
                    &left.source_id,
                    left.source_generation,
                )
                    .cmp(&(
                        &right.host_id,
                        &right.device_id,
                        &right.source_id,
                        right.source_generation,
                    ))
            });
        receipt.ephemeral_source_keys.dedup();
        receipt.uses.extend(uses);
        receipt.uses.compact_sort();
        receipt
            .uses
            .dedup_by(|left, right| left.source == right.source);
        Ok(())
    }

    pub(crate) fn visual_replay_receipt(
        &self,
        turn_id: &str,
    ) -> Result<Option<(Vec<VisualReplayUse>, bool, bool)>> {
        Ok(self
            .perception_state_raw()?
            .replay_receipts
            .get(turn_id)
            .map(|receipt| {
                (
                    receipt.uses.clone(),
                    receipt.ephemeral_context_present,
                    receipt.subject_visual_unresolved,
                )
            }))
    }

    pub(super) fn verify_turn_external_content_manifest(
        &self,
        turn_id: &str,
        manifest: &TranscriptExternalContentManifestV1,
    ) -> Result<()> {
        valid_id(turn_id, "turn_id")?;
        if manifest.request_sha256.is_empty()
            || manifest.request_sha256.len() > 64
            || manifest.uses.len() > 128
            || manifest
                .request_sha256
                .iter()
                .any(|digest| !valid_sha256(digest))
            || manifest
                .request_sha256
                .windows(2)
                .any(|pair| pair[0] >= pair[1])
            || manifest.uses.windows(2).any(|pair| pair[0] >= pair[1])
        {
            return Err(invalid("turn external-content manifest is not canonical"));
        }
        let (retention, candidates) = self.visual_turn_episode_candidates(turn_id, false)?;
        let replayed = self
            .visual_replay_receipt(turn_id)?
            .map(|(uses, _, _)| uses)
            .unwrap_or_default();
        if (!candidates.is_empty() || !replayed.is_empty())
            && retention.is_none_or(|ceiling| !ceiling.permits_durable_semantic())
        {
            return Err(invalid(
                "turn external-content manifest has no durable visual source closure",
            ));
        }
        let mut direct_index = std::collections::BTreeSet::new();
        for (intake, _) in &candidates {
            let episode = &intake.episode;
            if let (Ok(source_ref), Some(delivery)) =
                (episode.source_ref(), episode.delivery.as_ref())
            {
                direct_index.insert((
                    source_ref,
                    episode.input_id.as_str(),
                    delivery.packet_id.as_str(),
                    delivery.final_request_sha256.as_str(),
                    delivery.receipt_sha256.as_str(),
                ));
            }
        }
        let replayed_index: std::collections::BTreeSet<(
            &PerceptionEpisodeSourceRef,
            &PerceptionReplayOwnerV1,
        )> = replayed
            .iter()
            .map(|use_| (&use_.source, &use_.owner))
            .collect();
        let mut seen_direct = HashSet::new();
        let mut seen_replayed = HashSet::new();
        for usage in &manifest.uses {
            let request_sha256 = match usage {
                TranscriptExternalContentUseV1::Visual {
                    source,
                    input_id,
                    packet_id,
                    request_sha256,
                    receipt_digest,
                    tool_observation_id,
                } => {
                    source.validate_contract()?;
                    valid_id(input_id, "input_id")?;
                    valid_id(packet_id, "packet_id")?;
                    if tool_observation_id
                        .as_deref()
                        .is_some_and(|id| valid_id(id, "tool_observation_id").is_err())
                    {
                        return Err(invalid("visual tool observation ID is invalid"));
                    }
                    let matched = direct_index.contains(&(
                        source.clone(),
                        input_id.as_str(),
                        packet_id.as_str(),
                        request_sha256.as_str(),
                        receipt_digest.as_str(),
                    ));
                    if !matched || !seen_direct.insert(source.clone()) {
                        return Err(invalid(
                            "visual external-content use differs from verified episode",
                        ));
                    }
                    request_sha256
                }
                TranscriptExternalContentUseV1::ReplayedVisual {
                    source,
                    owner,
                    request_sha256,
                } => {
                    source.validate_contract()?;
                    if !replayed_index.contains(&(source, owner))
                        || !seen_replayed.insert(source.clone())
                    {
                        return Err(invalid(
                            "replayed visual external-content use differs from its owner",
                        ));
                    }
                    request_sha256
                }
                TranscriptExternalContentUseV1::Other {
                    content_digest,
                    request_sha256,
                    tool_observation_id,
                    ..
                } => {
                    if !valid_sha256(content_digest)
                        || tool_observation_id
                            .as_deref()
                            .is_some_and(|id| valid_id(id, "tool_observation_id").is_err())
                    {
                        return Err(invalid("other external-content use is invalid"));
                    }
                    request_sha256
                }
            };
            if manifest
                .request_sha256
                .binary_search(request_sha256)
                .is_err()
            {
                return Err(invalid(
                    "external-content use has no attested final request",
                ));
            }
        }
        if seen_direct.len() != candidates.len() || seen_replayed.len() != replayed.len() {
            return Err(invalid(
                "external-content manifest omits a visual source in this turn",
            ));
        }
        Ok(())
    }

    /// Gives the host exact SDK-known visual entries for its complete final
    /// request inventory. The host must add every other external item and
    /// attest completeness itself; this helper does not make that claim.
    pub fn prepare_turn_visual_external_uses(
        &self,
        handle: &PerceptionHostHandle,
        turn_id: &str,
        replay_request_sha256: Option<&str>,
    ) -> Result<Vec<TranscriptExternalContentUseV1>> {
        self.ensure_visual_sdk_profile()?;
        valid_id(turn_id, "turn_id")?;
        self.perception_state_raw()?.validate_handle(handle)?;
        let (retention, candidates) = self.visual_turn_episode_candidates(turn_id, false)?;
        let replayed = self
            .visual_replay_receipt(turn_id)?
            .map(|(uses, _, _)| uses)
            .unwrap_or_default();
        if (!candidates.is_empty() || !replayed.is_empty())
            && retention.is_none_or(|ceiling| !ceiling.permits_durable_semantic())
        {
            return Err(invalid("turn has no durable visual source closure"));
        }
        let mut uses = Vec::with_capacity(candidates.len().saturating_add(replayed.len()));
        for (intake, _) in candidates {
            let episode = intake.episode;
            let delivery = episode
                .delivery
                .as_ref()
                .ok_or_else(|| invalid("visual source lacks host delivery proof"))?;
            uses.push(TranscriptExternalContentUseV1::Visual {
                source: episode.source_ref()?,
                input_id: episode.input_id,
                packet_id: delivery.packet_id.clone(),
                request_sha256: delivery.final_request_sha256.clone(),
                receipt_digest: delivery.receipt_sha256.clone(),
                tool_observation_id: None,
            });
        }
        if !replayed.is_empty() {
            let request_sha256 = replay_request_sha256
                .filter(|digest| valid_sha256(digest))
                .ok_or_else(|| {
                    invalid("replayed visual use needs the current final request digest")
                })?;
            for use_ in replayed {
                uses.push(TranscriptExternalContentUseV1::ReplayedVisual {
                    source: use_.source,
                    owner: use_.owner,
                    request_sha256: request_sha256.to_string(),
                });
            }
        }
        uses.compact_sort();
        Ok(uses)
    }

    /// Accepts the host's complete, ordered final-request inventory for a
    /// turn. Completeness remains host-attested; the SDK independently binds
    /// every known visual use to its admitted receipt or replay owner.
    pub fn submit_turn_external_content_manifest(
        &self,
        handle: &PerceptionHostHandle,
        turn_id: &str,
        manifest: TranscriptExternalContentManifestV1,
    ) -> Result<()> {
        self.ensure_visual_sdk_profile()?;
        self.verify_turn_external_content_manifest(turn_id, &manifest)?;
        let now_secs = self.config.clock.now_secs();
        let mut state = self.perception_state_with_budget()?;
        state.validate_handle(handle)?;
        if let Some((existing_handle, existing)) = state.external_content_manifests.get(turn_id) {
            if existing_handle.host_id != handle.host_id
                || existing_handle.device_id != handle.device_id
                || existing != &manifest
            {
                return Err(invalid("turn external-content manifest cannot be replaced"));
            }
            return Ok(());
        }
        let max_turns = state.budget.max_tracked_turns;
        let ttl_secs = state.budget.turn_state_ttl_secs;
        state.external_content_manifests.insert_or_touch(
            turn_id.to_string(),
            (handle.clone(), manifest),
            now_secs,
            max_turns,
            ttl_secs,
        );
        Ok(())
    }

    pub(crate) fn turn_external_content_manifest(
        &self,
        turn_id: &str,
    ) -> Result<Option<TranscriptExternalContentManifestV1>> {
        let stored = self
            .perception_state_raw()?
            .external_content_manifests
            .get(turn_id)
            .cloned();
        let Some((handle, manifest)) = stored else {
            return Ok(None);
        };
        self.perception_state_raw()?.validate_handle(&handle)?;
        self.verify_turn_external_content_manifest(turn_id, &manifest)?;
        Ok(Some(manifest))
    }

    pub(crate) fn clear_turn_external_content_manifest(&self, turn_id: &str) -> Result<()> {
        self.perception_state_raw()?
            .external_content_manifests
            .remove(turn_id);
        Ok(())
    }

    pub(crate) fn is_visual_turn_suppressed(&self, turn_id: &str) -> Result<bool> {
        if !self.visual_sdk_profile_supported() {
            return Ok(false);
        }
        Ok(self
            .perception_state_raw()?
            .suppressed_turns
            .contains_key(turn_id))
    }

    pub(crate) fn downgrade_visual_turn_taint_to_current_turn(
        &self,
        turn_id: &str,
    ) -> Result<bool> {
        if !self.visual_sdk_profile_supported() {
            return Ok(false);
        }
        let Some(platform) = self.config.store_platform.as_ref() else {
            return Ok(false);
        };
        let scope = self.visual_authorization_scope(Some(turn_id));
        let subject_incarnation = self
            .subject_registry()
            .active_ref(self.subject_id())?
            .incarnation;
        let event_scope = StoreEventScope::new(
            self.config.identity.agent_id.clone(),
            self.config.identity.owner_id.clone(),
            self.config.scope.channel.clone(),
            self.config.scope.chat_id.clone(),
        )
        .with_memory_space(self.config.memory_space_id.clone())
        .with_subject(self.config.subject_id.clone())
        .with_conversation(self.config.scope.conversation_id_or_chat_id().to_string());
        platform.downgrade_perception_turn_taint_to_current_turn(
            &scope,
            subject_incarnation,
            event_scope,
            self.config.clock.now_secs().max(1),
        )
    }

    pub(crate) fn clear_settled_visual_turn(&self, turn_id: &str) -> Result<()> {
        if !self.visual_sdk_profile_supported() {
            return Ok(());
        }
        let _gate = self.perception.lock_mutation_gate()?;
        self.perception_state_raw()?.clear_settled_turn(turn_id);
        Ok(())
    }

    pub(crate) fn ephemeral_replay_source_keys(
        &self,
        turn_id: &str,
    ) -> Result<Vec<PerceptionSourceKey>> {
        Ok(self
            .perception_state_raw()?
            .replay_receipts
            .get(turn_id)
            .map_or_else(Vec::new, |receipt| receipt.ephemeral_source_keys.clone()))
    }
    pub(crate) fn record_beetle_visual_observation(
        &self,
        input_id: &str,
        inference_response_body: &[u8],
        request_receipt_digest: &str,
        observation: VisualObservation,
        retain_media: bool,
    ) -> Result<()> {
        self.ensure_visual_sdk_profile()?;
        self.perception_state_with_budget()?
            .record_beetle_observation(
                input_id,
                inference_response_body,
                request_receipt_digest,
                observation,
                retain_media,
                self.config.clock.now_secs(),
            )
    }
    pub fn authorize_visual_inference(
        &self,
        handle: &PerceptionHostHandle,
        input_id: &str,
        authorization: VisualInferenceAuthorization,
    ) -> Result<()> {
        self.ensure_visual_sdk_profile()?;
        self.perception_state_with_budget()?.authorize_inference(
            handle,
            input_id,
            authorization,
            self.config.clock.now_secs(),
        )
    }

    pub(crate) fn visual_inference_input(
        &self,
        input_id: &str,
    ) -> Result<VerifiedVisualInferenceInput> {
        self.ensure_visual_sdk_profile()?;
        let input = self
            .perception_state_with_budget()?
            .inference_input(input_id, self.config.clock.now_secs())?;
        self.assert_visual_source_authorized(
            &input.scope,
            &input.source_key,
            input.source_kind,
            input.revoke_epoch,
            input.authorization_generation,
            input.retention,
        )?;
        Ok(input)
    }

    pub(crate) fn independent_visual_episode_intake(
        &self,
        input_id: &str,
    ) -> Result<PerceptionTurnEpisodeIntakeV1> {
        self.ensure_visual_sdk_profile()?;
        let intake = self
            .perception_state_with_budget()?
            .independent_episode_intake(input_id, self.config.clock.now_secs())?;
        let episode = &intake.episode;
        self.assert_visual_source_authorized(
            &self.visual_authorization_scope(None),
            &episode.source,
            episode.source_kind,
            episode.revoke_epoch,
            episode.authorization_generation,
            episode.retention_ceiling,
        )?;
        Ok(intake)
    }

    pub(crate) fn mark_independent_visual_episode_persisted(&self, input_id: &str) -> Result<()> {
        self.perception_state_raw()?
            .mark_independent_persisted(input_id)
    }

    pub(crate) fn has_verified_host_delivery(&self, input_id: &str) -> Result<bool> {
        valid_id(input_id, "input_id")?;
        let candidate = {
            let state = self.perception_state_raw()?;
            let found = state
                .tainted_turns
                .iter()
                .find_map(|(turn_id, taints)| {
                    taints
                        .iter()
                        .find(|taint| taint.input_id == input_id)
                        .and_then(|taint| {
                            (!taint.revoked && taint.delivery.is_some()).then(|| {
                                (
                                    turn_id.clone(),
                                    taint.source_key.clone(),
                                    taint.input_id.clone(),
                                    taint.revoke_epoch,
                                )
                            })
                        })
                })
                .or_else(|| {
                    state.active.iter().find_map(|entry| {
                        if entry.input_id != input_id || !entry.delivery_attested {
                            return None;
                        }
                        if !state
                            .sources
                            .get(&SourceIdentity::from_key(&entry.source_key))
                            .is_some_and(|epoch| {
                                !epoch.revoked && epoch.revoke_epoch == entry.revoke_epoch
                            })
                        {
                            return None;
                        }
                        entry.delivery_turn_id.as_ref().map(|turn_id| {
                            (
                                turn_id.clone(),
                                entry.source_key.clone(),
                                entry.input_id.clone(),
                                entry.revoke_epoch,
                            )
                        })
                    })
                });
            found
        };
        let Some((turn_id, source_key, input_id, revoke_epoch)) = candidate else {
            return Ok(false);
        };
        let marker = self.visual_turn_persisted_taint(&turn_id)?;
        let Some(marker) = marker else {
            return Ok(false);
        };
        let commitment = perception_source_commitment(&source_key, &input_id, revoke_epoch)?;
        Ok(marker.source_commitments.contains(&commitment))
    }
    pub fn register_perception_host(
        &self,
        host_id: impl Into<String>,
        device_id: Option<String>,
    ) -> Result<PerceptionHostHandle> {
        self.ensure_visual_sdk_profile()?;
        self.perception_state_raw()?
            .register_host(host_id.into(), device_id)
    }

    pub fn register_visual_tool_snapshot(
        &self,
        handle: &PerceptionHostHandle,
        snapshot: VisualToolRegistrySnapshot,
    ) -> Result<()> {
        self.ensure_visual_sdk_profile()?;
        let _gate = self.perception.lock_mutation_gate()?;
        self.perception_state_raw()?
            .set_tool_registry(handle, snapshot)
    }

    pub fn submit_visual_input(
        &self,
        handle: &PerceptionHostHandle,
        mut input: PerceptionInputEnvelope<VisualInput>,
        retention: PerceptionRetentionCeiling,
        position: VisualTurnPosition,
        capture_context: Option<VisualCaptureContext>,
    ) -> Result<VisualSubmissionReport> {
        self.ensure_visual_sdk_profile()?;
        self.validate_visual_source_owner(&input.source.key)?;
        if input.scope.memory_space_id != self.config.memory_space_id
            || input.scope.subject_id != self.subject_id()
            || input.scope.relationship_id.as_deref()
                != self
                    .config
                    .scoped_runtime
                    .relationship_scope
                    .as_ref()
                    .map(|relationship| relationship.relationship_id.as_str())
            || input.scope.session_id != self.config.scope.conversation_id_or_chat_id()
        {
            return Err(invalid(
                "visual input scope differs from the mounted Runtime",
            ));
        }
        input.scope.subject_id.clone_from(&self.config.subject_id);
        if input.source.kind == PerceptionSourceKind::HumanUserSharedMedia
            && input.scope.turn_id.is_none()
        {
            return Err(invalid("user-shared media must be bound to its turn"));
        }
        let now_secs = self.config.clock.now_secs();
        let mark_scope = input.scope.clone();
        let mark_source = input.source.key.clone();
        let mark_kind = input.source.kind;
        let mark_input_id = input.input_id.clone();
        let mark_epoch = input.revoke_epoch;
        let _gate = self.perception.lock_mutation_gate()?;
        let authorization_generation = {
            let state = self.perception_state_raw()?;
            state
                .source_authorizations
                .get(&SourceIdentity::from_key(&mark_source))
                .map_or(0, |authorization| authorization.authorization_generation)
        };
        self.assert_visual_source_authorized(
            &mark_scope,
            &mark_source,
            mark_kind,
            mark_epoch,
            authorization_generation,
            retention,
        )?;
        let prepared = {
            let state = self.perception_state_with_budget()?;
            state.plan_submit_visual(
                handle,
                input,
                retention,
                position,
                capture_context,
                now_secs,
            )?
        };
        if mark_scope.turn_id.is_some() {
            self.mark_visual_turn_taint(
                &mark_scope,
                &mark_source,
                &mark_input_id,
                mark_epoch,
                retention,
                now_secs,
            )?;
        }
        let report = self.perception_state_raw()?.apply_submit_visual(prepared);
        Ok(report)
    }

    /// Returns only later revisions of the current turn. It does not mutate a
    /// previously delivered system text block.
    pub fn append_visual_delivery(
        &self,
        handle: &PerceptionHostHandle,
        turn_id: &str,
        since_revision: u64,
    ) -> Result<Option<ProviderVisualDeliveryPacket>> {
        self.ensure_visual_sdk_profile()?;
        valid_id(turn_id, "turn_id")?;
        self.prepare_visual_delivery_with_taint(handle, turn_id, since_revision)
    }

    pub fn attest_visual_delivery(
        &self,
        handle: &PerceptionHostHandle,
        receipt: HostVisualDeliveryReceipt,
    ) -> Result<VisualDeliveryProof> {
        self.ensure_visual_sdk_profile()?;
        let _gate = self.perception.lock_mutation_gate()?;
        let checks = {
            let state = self.perception_state_with_budget()?;
            state.collect_dedup_auth_checks(
                receipt
                    .ordered_parts
                    .iter()
                    .map(|sent| (sent.input_id.as_str(), &sent.source_key)),
                "visual receipt source has expired",
            )?
        };
        for check in &checks {
            self.assert_visual_source_authorized(
                &check.scope,
                &check.source_key,
                check.source_kind,
                check.revoke_epoch,
                check.authorization_generation,
                check.retention,
            )?;
        }
        self.perception_state_raw()?
            .attest_host_send(handle, receipt, self.config.clock.now_secs())
    }

    pub fn record_visual_provider_response(
        &self,
        handle: &PerceptionHostHandle,
        packet_id: &str,
        final_request_sha256: &str,
        response_body: Vec<u8>,
    ) -> Result<VisualDeliveryProof> {
        self.ensure_visual_sdk_profile()?;
        let _gate = self.perception.lock_mutation_gate()?;
        let checks = {
            let state = self.perception_state_raw()?;
            let packet = state
                .packets
                .get(packet_id)
                .ok_or_else(|| invalid("visual provider packet is unavailable"))?;
            state.collect_dedup_auth_checks(
                packet
                    .packet
                    .parts
                    .iter()
                    .map(|part| (part.input_id.as_str(), &part.source_key)),
                "visual provider source has expired",
            )?
        };
        for check in &checks {
            self.assert_visual_source_authorized(
                &check.scope,
                &check.source_key,
                check.source_kind,
                check.revoke_epoch,
                check.authorization_generation,
                check.retention,
            )?;
        }
        self.perception_state_raw()?.mark_provider_response(
            handle,
            packet_id,
            final_request_sha256,
            response_body,
        )
    }

    pub fn revoke_visual_source(
        &self,
        handle: &PerceptionHostHandle,
        source_id: &str,
    ) -> Result<u64> {
        self.ensure_visual_sdk_profile()?;
        let _gate = self.perception.lock_mutation_gate()?;
        let prepared = {
            let state = self.perception_state_raw()?;
            state.plan_revoke_source(handle, source_id)?
        };
        if prepared.prior_generation > 0 {
            let scope = self.visual_authorization_scope(None);
            let key = PerceptionSourceKey {
                subject_incarnation: self
                    .subject_registry()
                    .active_ref(self.subject_id())?
                    .incarnation,
                host_id: prepared.identity.host_id,
                device_id: prepared.identity.device_id,
                source_id: prepared.identity.source_id,
                source_generation: prepared.prior_generation,
            };
            self.config
                .store_platform
                .as_ref()
                .ok_or_else(|| invalid("visual revocation requires the Store"))?
                .advance_perception_source_fence(
                    &scope,
                    &key,
                    prepared.new_epoch,
                    self.visual_event_scope(),
                    format!(
                        "visual-revoke:sha256:{:x}",
                        Sha256::digest(
                            bm_core::compact_runtime::json::to_vec(&(&key, prepared.new_epoch))
                                .map_err(|error| invalid(error.to_string()))?
                        )
                    ),
                    self.config.clock.now_secs(),
                )?;
        }
        self.perception_state_raw()?
            .revoke_source(handle, source_id)
    }

    pub fn clear_perception_session(&self) -> Result<Vec<VisualSourceRevocation>> {
        self.ensure_visual_sdk_profile()?;
        let _gate = self.perception.lock_mutation_gate()?;
        let revoked = self.perception_state_raw()?.plan_clear_session();
        self.persist_visual_revocations(&revoked)?;
        Ok(self.perception_state_raw()?.clear_session())
    }

    /// Evict stale RAM references only after an authoritative withdrawal. A
    /// newer authorization may already be live, including for the same device.
    pub(crate) fn invalidate_withdrawn_visual_source(
        &self,
        source: &PerceptionEpisodeSourceRef,
    ) -> Result<()> {
        self.ensure_visual_sdk_profile()?;
        let _gate = self.perception.lock_mutation_gate()?;
        let key = &source.source;
        let fence = self
            .config
            .store_platform
            .as_ref()
            .ok_or_else(|| invalid("visual withdrawal has no Store"))?
            .read_perception_source_fence(&self.visual_authorization_scope(None), key)?
            .ok_or_else(|| invalid("visual withdrawal did not persist a fence"))?;
        let revoked = (fence.revoked_source_generation, fence.revoked_epoch);
        let mut state = self.perception_state_raw()?;
        let identity = SourceIdentity::from_key(key);
        let matches = |candidate: &PerceptionSourceKey| {
            candidate.subject_incarnation == key.subject_incarnation
                && candidate.host_id == key.host_id
                && candidate.device_id == key.device_id
                && candidate.source_id == key.source_id
                && candidate.source_generation <= revoked.0
        };
        let stale = |candidate: &PerceptionSourceKey, epoch: u64| {
            matches(candidate) && (candidate.source_generation, epoch) <= revoked
        };
        if let Some(epoch) = state.sources.get_mut(&identity) {
            if (epoch.generation, epoch.revoke_epoch) <= revoked {
                epoch.revoked = true;
                epoch.revoke_epoch = epoch.revoke_epoch.saturating_add(1);
            }
        }
        if state
            .source_authorizations
            .get(&identity)
            .is_some_and(|auth| stale(&auth.source_key, auth.revoke_epoch))
        {
            state.source_authorizations.remove(&identity);
        }
        let mut removed_bytes = 0usize;
        let mut expired = Vec::new();
        state.active.retain(|entry| {
            if !stale(&entry.source_key, entry.revoke_epoch) {
                return true;
            }
            removed_bytes = removed_bytes.saturating_add(entry.media_bytes);
            expired.push(entry.input_id.clone());
            false
        });
        state.media_bytes = state.media_bytes.saturating_sub(removed_bytes);
        state.remove_packets_using_inputs(&expired);
        for taint in state.tainted_turns.values_mut().flatten() {
            if stale(&taint.source_key, taint.revoke_epoch) {
                taint.revoked = true;
                taint.delivery = None;
            }
        }
        state
            .ephemeral_turns
            .retain(|turn| !turn.source_keys.iter().any(&matches));
        state.replay_receipts.retain(|_, receipt| {
            !receipt.ephemeral_source_keys.iter().any(&matches)
                && !receipt
                    .uses
                    .iter()
                    .any(|usage| stale(&usage.source.source, usage.source.revoke_epoch))
                && !receipt
                    .unresolved_subject_sources
                    .iter()
                    .any(|src| stale(&src.source, src.revoke_epoch))
        });
        state.external_content_manifests.retain(|_, (_, manifest)| {
            !manifest.uses.iter().any(|usage| match usage {
                TranscriptExternalContentUseV1::Visual { source, .. }
                | TranscriptExternalContentUseV1::ReplayedVisual { source, .. } => {
                    stale(&source.source, source.revoke_epoch)
                }
                _ => false,
            })
        });
        Ok(())
    }

    /// Atomically invalidates all current visual media and source generations
    /// while applying the host registry's unavailable snapshots.
    pub fn revoke_all_current_visual_sources(
        &self,
        unavailable_capabilities: Vec<PerceptionCapabilitySnapshot>,
    ) -> Result<Vec<VisualSourceRevocation>> {
        self.ensure_visual_sdk_profile()?;
        let _gate = self.perception.lock_mutation_gate()?;
        let revoked = {
            let state = self.perception_state_raw()?;
            state.plan_revoke_all_current_visual_sources(&unavailable_capabilities)?
        };
        self.persist_visual_revocations(&revoked)?;
        Ok(self
            .perception_state_raw()?
            .apply_revoke_all_current_visual_sources(unavailable_capabilities))
    }

    pub(super) fn persist_visual_revocations(
        &self,
        revoked: &[VisualSourceRevocation],
    ) -> Result<()> {
        let scope = self.visual_authorization_scope(None);
        let subject_incarnation = self
            .subject_registry()
            .active_ref(self.subject_id())?
            .incarnation;
        let fences = revoked
            .iter()
            .filter(|entry| entry.prior_source_generation > 0)
            .map(|entry| {
                (
                    scope.clone(),
                    PerceptionSourceKey {
                        subject_incarnation,
                        host_id: entry.host_id.clone(),
                        device_id: entry.device_id.clone(),
                        source_id: entry.source_id.clone(),
                        source_generation: entry.prior_source_generation,
                    },
                    entry.revoke_epoch,
                )
            })
            .collect::<Vec<_>>();
        if fences.is_empty() {
            return Ok(());
        }
        let transaction_id = format!(
            "visual-revoke-all:sha256:{:x}",
            Sha256::digest(
                bm_core::compact_runtime::json::to_vec(&fences)
                    .map_err(|error| invalid(error.to_string()))?
            )
        );
        self.config
            .store_platform
            .as_ref()
            .ok_or_else(|| invalid("visual revocation requires the Store"))?
            .advance_perception_source_fences(
                &fences,
                self.visual_event_scope(),
                transaction_id,
                self.config.clock.now_secs(),
            )?;
        Ok(())
    }

    /// Current typed sensory views for a self-runtime operation. Media bytes
    /// remain in the separately governed delivery packet, never in a text field.
    pub fn current_visual_views(&self) -> Result<Vec<VisualView>> {
        self.ensure_visual_sdk_profile()?;
        Ok(self
            .perception_state_with_budget()?
            .visual_views(self.config.clock.now_secs()))
    }

    pub(crate) fn remember_ephemeral_visual_turn(
        &self,
        turn: &CanonicalTurnDelta,
        inherited_source_keys: &[PerceptionSourceKey],
    ) -> Result<()> {
        self.ensure_visual_sdk_profile()?;
        let now_secs = self.config.clock.now_secs();
        let mut messages =
            Vec::with_capacity(turn.input_messages.len() + turn.assistant_messages.len());
        for (index, input) in turn.input_messages.iter().enumerate() {
            messages.push(SessionMessage::new(
                format!("visual-ephemeral:{}:input:{index}", turn.turn_id),
                input.role.clone(),
                input.content.clone(),
                input.observed_at.max(now_secs),
                now_secs,
                input.speaker_id.clone(),
                input.speaker_kind.clone(),
            ));
        }
        for (index, assistant) in turn.assistant_messages.iter().enumerate() {
            let message = &assistant.message;
            messages.push(SessionMessage::new(
                format!("visual-ephemeral:{}:assistant:{index}", turn.turn_id),
                message.role.clone(),
                message.content.clone(),
                message.observed_at.max(now_secs),
                now_secs,
                message.speaker_id.clone(),
                message.speaker_kind.clone(),
            ));
        }
        self.perception_state_with_budget()?
            .remember_ephemeral_turn(&turn.turn_id, messages, inherited_source_keys, now_secs)
    }

    pub(crate) fn ephemeral_visual_context(
        &self,
    ) -> Result<(Vec<SessionMessage>, Vec<PerceptionSourceKey>)> {
        if !self.visual_sdk_profile_supported() {
            return Ok((Vec::new(), Vec::new()));
        }
        Ok(self
            .perception_state_with_budget()?
            .ephemeral_context(self.config.clock.now_secs()))
    }

    pub(crate) fn current_perception_capabilities(
        &self,
        active_host: Option<&PerceptionHostHandle>,
    ) -> Result<Vec<PerceptionCapabilitySnapshot>> {
        let state = self.perception_state_raw()?;
        if let Some(handle) = active_host {
            state.validate_handle(handle)?;
        }
        Ok(state
            .capabilities()
            .into_iter()
            .map(|mut capability| {
                let local = active_host.is_some_and(|handle| {
                    handle.host_id == capability.host_id
                        && handle.device_id.as_deref() == Some(capability.device_id.as_str())
                });
                if !local && capability.state == PerceptionCapabilityState::Available {
                    capability.state = PerceptionCapabilityState::PresentUnavailable;
                    capability.unavailable_reason =
                        Some(bm_core::memory::PerceptionUnavailableReason::ToolUnavailable);
                }
                capability
            })
            .collect())
    }

    pub(crate) fn prepare_visual_for_project(
        &self,
        binding: &bm_core::memory::ProceduralProjectionBindingV1,
        handle: Option<&PerceptionHostHandle>,
    ) -> Result<Option<ProviderVisualDeliveryPacket>> {
        let bm_core::memory::ProceduralProjectionBindingV1::Turn { turn_id } = binding else {
            return Ok(None);
        };
        if !self.visual_sdk_profile_supported() || handle.is_none() {
            return Ok(None);
        }
        self.prepare_visual_delivery_with_taint(handle.expect("checked"), turn_id, 0)
    }

    pub(crate) fn visual_turn_sources(
        &self,
        turn_id: &str,
    ) -> Result<
        Vec<(
            PerceptionSourceKey,
            PerceptionRetentionCeiling,
            Option<String>,
        )>,
    > {
        Ok(self
            .perception_state_with_budget()?
            .turn_sources(turn_id, self.config.clock.now_secs()))
    }

    pub(crate) fn visual_turn_episode_candidates(
        &self,
        turn_id: &str,
        include_media_bytes: bool,
    ) -> Result<VisualTurnEpisodeCandidates> {
        let marker = self.visual_turn_persisted_taint(turn_id)?;
        let replay = self.visual_replay_receipt(turn_id)?;
        let now_secs = self.config.clock.now_secs();
        let (ram_retention, episodes) = self
            .perception_state_with_budget()?
            .turn_episode_candidates(turn_id, now_secs, include_media_bytes)?;
        for (intake, _) in &episodes {
            let scope = PerceptionScope {
                memory_space_id: intake.episode.memory_space_id.clone(),
                subject_id: intake.episode.subject_id.clone(),
                relationship_id: intake.episode.relationship_id.clone(),
                session_id: self.config.scope.conversation_id_or_chat_id().to_string(),
                turn_id: Some(turn_id.to_string()),
                step_id: None,
            };
            self.assert_visual_source_authorized(
                &scope,
                &intake.episode.source,
                intake.episode.source_kind,
                intake.episode.revoke_epoch,
                intake.episode.authorization_generation,
                intake.episode.retention_ceiling,
            )?;
        }
        let Some(marker) = marker else {
            if ram_retention.is_some()
                || replay.as_ref().is_some_and(|(uses, _, _)| !uses.is_empty())
            {
                return Err(invalid("visual turn lacks its durable taint marker"));
            }
            return Ok((
                replay.and_then(|(_, ephemeral, unresolved)| {
                    (ephemeral || unresolved).then_some(PerceptionRetentionCeiling::CurrentTurn)
                }),
                Vec::new(),
            ));
        };
        if marker.retention_ceiling == PerceptionRetentionCeiling::CurrentTurn {
            return Ok((Some(PerceptionRetentionCeiling::CurrentTurn), Vec::new()));
        }
        let mut commitments = self
            .perception_state_raw()?
            .tainted_turns
            .get(turn_id)
            .into_iter()
            .flatten()
            .map(|taint| {
                perception_source_commitment(&taint.source_key, &taint.input_id, taint.revoke_epoch)
            })
            .collect::<Result<Vec<_>>>()?;
        if let Some((uses, _, _)) = &replay {
            commitments.extend(
                uses.iter()
                    .map(|use_| {
                        perception_source_commitment(
                            &use_.source.source,
                            &use_.source.episode_id,
                            use_.source.revoke_epoch,
                        )
                    })
                    .collect::<Result<Vec<_>>>()?,
            );
        }
        commitments.compact_sort();
        commitments.dedup();
        if commitments != marker.source_commitments {
            return Ok((Some(PerceptionRetentionCeiling::CurrentTurn), Vec::new()));
        }
        if replay
            .as_ref()
            .is_some_and(|(_, ephemeral, unresolved)| *ephemeral || *unresolved)
            || ram_retention == Some(PerceptionRetentionCeiling::CurrentTurn)
        {
            return Ok((Some(PerceptionRetentionCeiling::CurrentTurn), Vec::new()));
        }
        let replay_retention = replay.as_ref().and_then(|(uses, _, _)| {
            (!uses.is_empty()).then_some(PerceptionRetentionCeiling::DurableSemantic)
        });
        let effective = match (ram_retention, replay_retention) {
            (Some(left), Some(right)) => left.min(right),
            (Some(left), None) => left,
            (None, Some(right)) => right,
            (None, None) => return Ok((Some(PerceptionRetentionCeiling::CurrentTurn), Vec::new())),
        };
        if marker.retention_ceiling != effective
            && !(effective == PerceptionRetentionCeiling::CurrentTurn && episodes.is_empty())
        {
            return Err(invalid("visual turn retention differs from durable taint"));
        }
        Ok((Some(effective), episodes))
    }

    pub(crate) fn visual_turn_persisted_taint(
        &self,
        turn_id: &str,
    ) -> Result<Option<PerceptionTurnTaintV1>> {
        let platform = self
            .config
            .store_platform
            .as_ref()
            .ok_or_else(|| invalid("visual taint verification requires the Store"))?;
        platform.read_perception_turn_taint(
            &self.config.memory_space_id,
            &self.config.subject_id,
            self.subject_registry()
                .active_ref(self.subject_id())?
                .incarnation,
            self.config.scope.conversation_id_or_chat_id(),
            turn_id,
        )
    }

    pub(super) fn prepare_visual_delivery_with_taint(
        &self,
        handle: &PerceptionHostHandle,
        turn_id: &str,
        since_revision: u64,
    ) -> Result<Option<ProviderVisualDeliveryPacket>> {
        let now_secs = self.config.clock.now_secs();
        let _gate = self.perception.lock_mutation_gate()?;
        let Some(prepared) = ({
            let state = self.perception_state_with_budget()?;
            state.plan_prepare_turn(
                handle,
                self.config.scope.conversation_id_or_chat_id(),
                turn_id,
                since_revision,
                now_secs,
            )?
        }) else {
            return Ok(None);
        };
        for check in &prepared.auth_checks {
            self.assert_visual_source_authorized(
                &check.scope,
                &check.source_key,
                check.source_kind,
                check.revoke_epoch,
                check.authorization_generation,
                check.retention,
            )?;
        }
        for mark in &prepared.taint_marks {
            self.mark_visual_turn_taint(
                &mark.scope,
                &mark.source_key,
                &mark.input_id,
                mark.revoke_epoch,
                mark.retention,
                now_secs,
            )?;
        }
        let packet = self.perception_state_raw()?.apply_prepare_turn(prepared);
        Ok(Some(packet))
    }

    pub(super) fn mark_visual_turn_taint(
        &self,
        scope: &PerceptionScope,
        source: &PerceptionSourceKey,
        input_id: &str,
        revoke_epoch: u64,
        retention: PerceptionRetentionCeiling,
        now_secs: u64,
    ) -> Result<()> {
        let platform = self
            .config
            .store_platform
            .as_ref()
            .ok_or_else(|| invalid("visual turn taint requires the governed Store"))?;
        platform.mark_perception_turn_taint(
            scope,
            PerceptionTurnTaintInput {
                source,
                input_id,
                revoke_epoch,
                retention_ceiling: retention,
            },
            StoreEventScope::new(
                self.config.identity.agent_id.clone(),
                self.config.identity.owner_id.clone(),
                self.config.scope.channel.clone(),
                self.config.scope.chat_id.clone(),
            )
            .with_memory_space(self.config.memory_space_id.clone())
            .with_subject(self.config.subject_id.clone())
            .with_conversation(self.config.scope.conversation_id_or_chat_id().to_string()),
            now_secs,
        )?;
        Ok(())
    }

    pub(crate) fn ensure_visual_sdk_profile(&self) -> Result<()> {
        if self.visual_sdk_profile_supported() {
            self.ensure_subject_authority()
        } else {
            Err(Error::capability_unavailable(
                "perception_runtime",
                "visual_perception",
                crate::capability::capability_unavailable_reason(
                    self.capabilities.visual_perception,
                ),
            ))
        }
    }

    pub(crate) fn visual_sdk_profile_supported(&self) -> bool {
        self.capabilities.visual_perception.visible
    }
}

pub(super) fn packet_digest(turn_id: &str, revision: u64, parts: &[ProviderVisualPart]) -> String {
    let mut hasher = Sha256::new();
    hash_framed(&mut hasher, turn_id.as_bytes());
    hasher.update(revision.to_be_bytes());
    hasher.update((parts.len() as u64).to_be_bytes());
    for part in parts {
        hash_framed(&mut hasher, part.input_id.as_bytes());
        hash_framed(&mut hasher, part.source_key.host_id.as_bytes());
        hash_framed(
            &mut hasher,
            part.source_key
                .device_id
                .as_deref()
                .unwrap_or("")
                .as_bytes(),
        );
        hash_framed(&mut hasher, part.source_key.source_id.as_bytes());
        hasher.update(part.source_key.subject_incarnation.to_be_bytes());
        hasher.update(part.source_key.source_generation.to_be_bytes());
        hasher.update([match part.source_kind {
            PerceptionSourceKind::HostVisualObservation => 1,
            PerceptionSourceKind::HumanUserSharedMedia => 2,
            PerceptionSourceKind::HostStructuredObservation => 3,
        }]);
        hasher.update((part.ordinal as u64).to_be_bytes());
        hash_framed(
            &mut hasher,
            part.step_id.as_deref().unwrap_or("").as_bytes(),
        );
        hash_framed(&mut hasher, part.mime.as_bytes());
        hash_framed(&mut hasher, part.sha256.as_bytes());
    }
    format!("sha256:{:x}", hasher.finalize())
}

pub(super) fn hash_framed(hasher: &mut Sha256, bytes: &[u8]) {
    hasher.update((bytes.len() as u64).to_be_bytes());
    hasher.update(bytes);
}

pub(super) fn valid_sha256(value: &str) -> bool {
    value.len() == 71
        && value.starts_with("sha256:")
        && value[7..]
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

pub(super) fn valid_id(value: &str, field: &str) -> Result<()> {
    if value.is_empty()
        || value.len() > 160
        || value.trim() != value
        || value.chars().any(char::is_control)
    {
        return Err(invalid(format!("{field} is invalid")));
    }
    Ok(())
}

pub(super) fn invalid(message: impl Into<String>) -> Error {
    Error::invalid_input("perception_runtime", message)
}
