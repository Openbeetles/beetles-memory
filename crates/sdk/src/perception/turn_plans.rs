use std::collections::{BTreeSet, HashSet};
use std::sync::Arc;

use super::coordinator::VisualSourceAuthCheck;
use super::*;

pub(super) struct PreparedVisualSubmission {
    pub(super) input_id: String,
    pub(super) scope: PerceptionScope,
    pub(super) time: PerceptionTime,
    pub(super) source_kind: PerceptionSourceKind,
    pub(super) source_key: PerceptionSourceKey,
    pub(super) source_ref: PerceptionSourceRef,
    pub(super) source_identity: SourceIdentity,
    pub(super) sensor_id: Option<String>,
    pub(super) revoke_epoch: u64,
    pub(super) view: VisualView,
    pub(super) parts: Vec<ProviderVisualPart>,
    pub(super) retention: PerceptionRetentionCeiling,
    pub(super) authorization_generation: u64,
    pub(super) position: VisualTurnPosition,
    pub(super) now_secs: u64,
    pub(super) media_bytes: usize,
    pub(super) capture_context: Option<VisualCaptureContext>,
    pub(super) audio_free_video_sha256: Option<String>,
}

pub(super) struct PreparedTurnTaintMark {
    pub(super) scope: PerceptionScope,
    pub(super) source_key: PerceptionSourceKey,
    pub(super) input_id: String,
    pub(super) revoke_epoch: u64,
    pub(super) retention: PerceptionRetentionCeiling,
}

pub(super) struct PreparedTurnDelivery {
    pub(super) turn_id: String,
    pub(super) now_secs: u64,
    pub(super) packet: ProviderVisualDeliveryPacket,
    pub(super) new_taints: Vec<TaintedVisual>,
    pub(super) auth_checks: Vec<VisualSourceAuthCheck>,
    pub(super) taint_marks: Vec<PreparedTurnTaintMark>,
}

impl RuntimePerceptionState {
    pub(super) fn is_active_expired(&self, entry: &ActiveVisual, now_secs: u64) -> bool {
        now_secs.saturating_sub(entry.admitted_at_secs) >= self.budget.media_ttl_secs
    }

    pub(super) fn plan_submit_visual(
        &self,
        handle: &PerceptionHostHandle,
        input: PerceptionInputEnvelope<VisualInput>,
        retention: PerceptionRetentionCeiling,
        position: VisualTurnPosition,
        capture_context: Option<VisualCaptureContext>,
        now_secs: u64,
    ) -> Result<PreparedVisualSubmission> {
        self.validate_handle(handle)?;
        input.validate_contract()?;
        if input.source.key.host_id != handle.host_id
            || input.source.key.device_id != handle.device_id
        {
            return Err(invalid(
                "visual source is outside the registered host device",
            ));
        }
        let media_sha256 = input
            .payload
            .media_parts()
            .iter()
            .map(|part| part.sha256.to_string())
            .collect::<Vec<_>>();
        let video_sha256 = match &input.payload {
            VisualInput::Video(video) => Some(video.media.sha256.as_str()),
            _ => None,
        };
        self.check_source_authorization(&input, retention, &media_sha256, video_sha256)?;
        if let Some(context) = &capture_context {
            context.validate_contract()?;
            if input.source.kind != PerceptionSourceKind::HostVisualObservation
                || context.source_key != input.source.key
                || input.time.observed_at_unix_ms != Some(context.captured_at_unix_ms)
                || input.scope.turn_id.as_deref() != context.active_interaction_turn_id.as_deref()
            {
                return Err(invalid(
                    "capture context differs from the admitted visual source",
                ));
            }
        }
        if input.source.kind == PerceptionSourceKind::HostVisualObservation {
            let PerceptionSourceRef::Sensor { sensor_id } = &input.source.source_ref else {
                return Err(invalid("host visual source lacks sensor identity"));
            };
            let form = match &input.payload {
                VisualInput::Image(_) => VisualCaptureForm::Image,
                VisualInput::Video(_) => VisualCaptureForm::Video,
                VisualInput::FrameStream(_) => VisualCaptureForm::FrameStream,
            };
            if !self.tool_registry.iter().any(|snapshot| {
                let capability = &snapshot.capability;
                capability.host_id == handle.host_id
                    && handle.device_id.as_deref() == Some(capability.device_id.as_str())
                    && capability.sensor_id == *sensor_id
                    && capability.state == PerceptionCapabilityState::Available
                    && snapshot.user_consent_attested
                    && capability.visual_forms.contains(&form)
            }) {
                return Err(invalid(
                    "host visual source has no current available capability",
                ));
            }
        }
        if matches!(
            position,
            VisualTurnPosition::AfterAssistantMessages { completed_count: 0 }
        ) || (matches!(position, VisualTurnPosition::AfterAssistantMessages { .. })
            != input.scope.step_id.is_some())
            || (input.scope.turn_id.is_none()
                && position != VisualTurnPosition::BeforeFirstAssistant)
        {
            return Err(invalid(
                "visual turn position does not match its step binding",
            ));
        }
        if self.active.iter().any(|entry| {
            !self.is_active_expired(entry, now_secs) && entry.input_id == input.input_id
        }) {
            return Err(invalid("visual input_id has already been admitted"));
        }
        let source_identity = SourceIdentity::from_key(&input.source.key);
        let authorization_generation = self
            .source_authorizations
            .get(&source_identity)
            .map_or(0, |grant| grant.authorization_generation);
        let sensor_id = match &input.source.source_ref {
            PerceptionSourceRef::Sensor { sensor_id } => Some(sensor_id.clone()),
            _ => None,
        };
        let audio_free_video_sha256 = self
            .source_authorizations
            .get(&source_identity)
            .and_then(|authorization| authorization.audio_free_video_sha256.clone());
        if let Some(epoch) = self.sources.get(&source_identity) {
            if input.revoke_epoch != epoch.revoke_epoch
                || input.source.key.source_generation < epoch.generation
                || (epoch.revoked && input.source.key.source_generation <= epoch.generation)
                || epoch.kind.is_some_and(|kind| kind != input.source.kind)
                || epoch.sensor_id != sensor_id
            {
                return Err(invalid(
                    "visual input uses a revoked or stale source generation",
                ));
            }
        }
        let view = VisualView::from_input(&input)?;
        let parts: Vec<ProviderVisualPart> = input
            .payload
            .media_parts()
            .into_iter()
            .map(|part| ProviderVisualPart {
                input_id: input.input_id.clone(),
                source_key: input.source.key.clone(),
                source_kind: input.source.kind,
                ordinal: part.ordinal,
                step_id: input.scope.step_id.clone(),
                mime: part.mime.to_string(),
                sha256: part.sha256.to_string(),
                frame_sequence: part.frame_sequence,
                observed_at_unix_ms: part.observed_at_unix_ms,
                bytes: Arc::from(part.bytes),
            })
            .collect();
        if parts.len() > self.budget.max_frames_per_stream {
            return Err(invalid(
                "visual input exceeds Runtime stream frame capacity",
            ));
        }
        let media_bytes = parts.iter().map(|part| part.bytes.len()).sum::<usize>();
        if media_bytes > self.budget.max_runtime_media_bytes {
            return Err(invalid("visual input exceeds Runtime media capacity"));
        }
        Ok(PreparedVisualSubmission {
            input_id: input.input_id,
            scope: input.scope,
            time: input.time,
            source_kind: input.source.kind,
            source_key: input.source.key,
            source_ref: input.source.source_ref,
            source_identity,
            sensor_id,
            revoke_epoch: input.revoke_epoch,
            view,
            parts,
            retention,
            authorization_generation,
            position,
            now_secs,
            media_bytes,
            capture_context,
            audio_free_video_sha256,
        })
    }

    pub(super) fn apply_submit_visual(
        &mut self,
        prepared: PreparedVisualSubmission,
    ) -> Result<VisualSubmissionReport> {
        self.prune_expired(prepared.now_secs);
        if prepared.parts.len() > self.budget.max_frames_per_stream {
            return Err(invalid("visual stream frame count exceeds Runtime budget"));
        }
        if prepared.media_bytes > self.budget.max_runtime_media_bytes {
            return Err(invalid("visual media bytes exceed Runtime budget"));
        }
        let mut evicted_input_ids = Vec::new();
        while self.media_bytes.saturating_add(prepared.media_bytes)
            > self.budget.max_runtime_media_bytes
            || self.active.len() >= MAX_ACTIVE_INPUTS
        {
            let Some(old) = self.active.pop_front() else {
                return Err(invalid("visual Runtime media capacity is unavailable"));
            };
            self.media_bytes = self.media_bytes.saturating_sub(old.media_bytes);
            evicted_input_ids.push(old.input_id);
        }
        let epoch = self
            .sources
            .entry(prepared.source_identity)
            .or_insert(SourceEpoch {
                generation: prepared.source_key.source_generation,
                revoke_epoch: prepared.revoke_epoch,
                revoked: false,
                kind: Some(prepared.source_kind),
                sensor_id: prepared.sensor_id,
            });
        epoch.generation = prepared.source_key.source_generation;
        epoch.revoked = false;
        epoch.kind = Some(prepared.source_kind);
        self.remove_packets_using_inputs(&evicted_input_ids);
        self.next_revision = self.next_revision.saturating_add(1);
        let revision = self.next_revision;
        let input_id = prepared.input_id.clone();
        let media_bytes = prepared.media_bytes;
        let retention = prepared.retention;
        let position = prepared.position;
        let now_secs = prepared.now_secs;
        self.active.push_back(ActiveVisual {
            input_id: prepared.input_id,
            scope: prepared.scope,
            time: prepared.time,
            source_kind: prepared.source_kind,
            source_key: prepared.source_key,
            source_ref: prepared.source_ref,
            revoke_epoch: prepared.revoke_epoch,
            view: prepared.view,
            parts: prepared.parts,
            retention,
            authorization_generation: prepared.authorization_generation,
            position,
            revision,
            admitted_at_secs: now_secs,
            media_bytes,
            capture_context: prepared.capture_context,
            audio_free_video_sha256: prepared.audio_free_video_sha256,
            inference_authorization: None,
            observation: None,
            retain_media: false,
            independent_persisted: false,
            delivery_attested: false,
            delivery_turn_id: None,
        });
        self.media_bytes = self.media_bytes.saturating_add(media_bytes);
        let taint_item = self.active.back().and_then(|entry| {
            entry.scope.turn_id.as_ref().map(|turn_id| {
                (
                    turn_id.clone(),
                    TaintedVisual {
                        input_id: entry.input_id.clone(),
                        source_key: entry.source_key.clone(),
                        source_kind: entry.source_kind,
                        source_ref: entry.source_ref.clone(),
                        scope: entry.scope.clone(),
                        time: entry.time,
                        revoke_epoch: entry.revoke_epoch,
                        retention,
                        authorization_generation: entry.authorization_generation,
                        position,
                        delivery: None,
                        revoked: false,
                        observation: None,
                        retain_media: false,
                        audio_free_video_sha256: entry.audio_free_video_sha256.clone(),
                        independent_persisted: false,
                    },
                )
            })
        });
        if let Some((turn_id, taint)) = taint_item {
            let max_turns = self.budget.max_tracked_turns;
            let ttl_secs = self.budget.turn_state_ttl_secs;
            let (slot, evicted_turns) = self
                .tainted_turns
                .get_or_insert_default_bounded(&turn_id, now_secs, max_turns, ttl_secs);
            if let Some(taints) = slot {
                taints.push(taint);
            }
            self.remove_packets_for_turns(&evicted_turns);
        }
        Ok(VisualSubmissionReport {
            input_id,
            revision,
            admitted_media_bytes: media_bytes,
            evicted_input_ids,
        })
    }

    pub(super) fn plan_prepare_turn(
        &self,
        handle: &PerceptionHostHandle,
        session_id: &str,
        turn_id: &str,
        since_revision: u64,
        now_secs: u64,
    ) -> Result<Option<PreparedTurnDelivery>> {
        self.validate_handle(handle)?;
        let selected: Vec<&ActiveVisual> = self
            .active
            .iter()
            .filter(|entry| {
                !self.is_active_expired(entry, now_secs)
                    && entry.revision > since_revision
                    && entry.scope.session_id == session_id
                    && entry
                        .scope
                        .turn_id
                        .as_deref()
                        .is_none_or(|bound| bound == turn_id)
            })
            .collect();
        if selected.is_empty() {
            return Ok(None);
        }
        let first_source = &selected[0].source_key;
        if selected.iter().any(|entry| {
            entry.source_key.host_id != first_source.host_id
                || entry.source_key.device_id != first_source.device_id
        }) {
            return Err(invalid(
                "one visual delivery packet cannot span multiple host devices",
            ));
        }
        if first_source.host_id != handle.host_id || first_source.device_id != handle.device_id {
            return Err(invalid("visual packet belongs to a different host device"));
        }
        let revision = selected
            .iter()
            .map(|entry| entry.revision)
            .max()
            .unwrap_or(0);
        let parts: Vec<ProviderVisualPart> = selected
            .iter()
            .flat_map(|entry| entry.parts.iter().cloned())
            .collect();
        let packet_id = packet_digest(turn_id, revision, &parts);
        let expired_inputs: HashSet<&str> = self
            .active
            .iter()
            .filter(|entry| self.is_active_expired(entry, now_secs))
            .map(|entry| entry.input_id.as_str())
            .collect();
        let evicted_turns = self.tainted_turns.predict_evicted_on_touch(
            turn_id,
            now_secs,
            self.budget.max_tracked_turns,
            self.budget.turn_state_ttl_secs,
        );
        let packet_survives = |p: &PreparedPacket| {
            !evicted_turns.contains(&p.packet.turn_id)
                && !p
                    .packet
                    .parts
                    .iter()
                    .any(|part| expired_inputs.contains(part.input_id.as_str()))
        };
        let already_present = self.packets.get(&packet_id).is_some_and(packet_survives);
        let surviving_packets = self.packets.values().filter(|p| packet_survives(p)).count();
        if !already_present && surviving_packets >= MAX_PREPARED_PACKETS {
            return Err(invalid("visual delivery packet capacity is exhausted"));
        }
        let new_taints: Vec<TaintedVisual> = selected
            .iter()
            .map(|entry| TaintedVisual {
                input_id: entry.input_id.clone(),
                source_key: entry.source_key.clone(),
                source_kind: entry.source_kind,
                source_ref: entry.source_ref.clone(),
                scope: entry.scope.clone(),
                time: entry.time,
                revoke_epoch: entry.revoke_epoch,
                retention: entry.retention,
                authorization_generation: entry.authorization_generation,
                position: entry.position,
                delivery: None,
                revoked: false,
                observation: entry.observation.clone(),
                retain_media: entry.retain_media,
                audio_free_video_sha256: entry.audio_free_video_sha256.clone(),
                independent_persisted: entry.independent_persisted,
            })
            .collect();
        let mut seen_auth = BTreeSet::new();
        let mut auth_checks = Vec::new();
        for entry in &selected {
            if seen_auth.insert((entry.input_id.clone(), entry.source_key.clone())) {
                auth_checks.push(VisualSourceAuthCheck {
                    scope: entry.scope.clone(),
                    source_key: entry.source_key.clone(),
                    source_kind: entry.source_kind,
                    revoke_epoch: entry.revoke_epoch,
                    authorization_generation: entry.authorization_generation,
                    retention: entry.retention,
                });
            }
        }
        let part_inputs: HashSet<&str> = parts.iter().map(|part| part.input_id.as_str()).collect();
        let mut taint_marks = Vec::new();
        let mut seen_taint_inputs = HashSet::new();
        if self.budget.max_tracked_turns > 0 {
            if !evicted_turns.contains(turn_id) {
                if let Some(existing) = self.tainted_turns.get(turn_id) {
                    for taint in existing {
                        seen_taint_inputs.insert(taint.input_id.clone());
                        if part_inputs.contains(taint.input_id.as_str()) {
                            let mut scope = taint.scope.clone();
                            scope.turn_id = Some(turn_id.to_string());
                            taint_marks.push(PreparedTurnTaintMark {
                                scope,
                                source_key: taint.source_key.clone(),
                                input_id: taint.input_id.clone(),
                                revoke_epoch: taint.revoke_epoch,
                                retention: taint.retention,
                            });
                        }
                    }
                }
            }
            for taint in &new_taints {
                if seen_taint_inputs.insert(taint.input_id.clone())
                    && part_inputs.contains(taint.input_id.as_str())
                {
                    let mut scope = taint.scope.clone();
                    scope.turn_id = Some(turn_id.to_string());
                    taint_marks.push(PreparedTurnTaintMark {
                        scope,
                        source_key: taint.source_key.clone(),
                        input_id: taint.input_id.clone(),
                        revoke_epoch: taint.revoke_epoch,
                        retention: taint.retention,
                    });
                }
            }
        }
        Ok(Some(PreparedTurnDelivery {
            turn_id: turn_id.to_string(),
            now_secs,
            packet: ProviderVisualDeliveryPacket {
                packet_id,
                turn_id: turn_id.to_string(),
                revision,
                parts,
            },
            new_taints,
            auth_checks,
            taint_marks,
        }))
    }

    pub(super) fn apply_prepare_turn(
        &mut self,
        prepared: PreparedTurnDelivery,
        commit_now_secs: u64,
    ) -> Result<ProviderVisualDeliveryPacket> {
        let effective_now = commit_now_secs.max(prepared.now_secs);
        self.prune_expired(effective_now);
        let max_turns = self.budget.max_tracked_turns;
        let ttl_secs = self.budget.turn_state_ttl_secs;
        let mut refreshed_taints = prepared.new_taints;
        // Trap C + TOCTOU guard: verify every prepared input is still live in `active`
        // and refresh observation/retain_media/independent_persisted BEFORE mutating state.
        for taint in &mut refreshed_taints {
            let Some(live) = self.active.iter().find(|entry| {
                entry.input_id == taint.input_id
                    && entry.source_key == taint.source_key
                    && entry.revoke_epoch == taint.revoke_epoch
            }) else {
                return Err(invalid(
                    "prepared visual input expired or was revoked before commit",
                ));
            };
            taint.observation.clone_from(&live.observation);
            taint.retain_media = live.retain_media;
            taint.independent_persisted = live.independent_persisted;
        }
        if !prepared.packet.parts.iter().all(|part| {
            self.active
                .iter()
                .any(|entry| entry.input_id == part.input_id && entry.source_key == part.source_key)
        }) {
            return Err(invalid(
                "prepared visual packet input expired or was evicted before commit",
            ));
        }
        let (slot, evicted_turns) = self.tainted_turns.get_or_insert_default_bounded(
            &prepared.turn_id,
            effective_now,
            max_turns,
            ttl_secs,
        );
        if let Some(taints) = slot {
            for new_taint in refreshed_taints {
                if !taints
                    .iter()
                    .any(|taint| taint.input_id == new_taint.input_id)
                {
                    taints.push(new_taint);
                }
            }
        }
        self.remove_packets_for_turns(&evicted_turns);
        let packet_id = prepared.packet.packet_id.clone();
        self.packets
            .entry(packet_id)
            .or_insert_with(|| PreparedPacket {
                packet: prepared.packet.clone(),
                level: VisualDeliveryProofLevel::SdkPrepared,
                receipt_sha256: None,
                final_request_sha256: None,
                response_sha256: None,
            });
        Ok(prepared.packet)
    }
}
