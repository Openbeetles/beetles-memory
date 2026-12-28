use std::sync::Arc;
use std::time::Duration;

use super::*;
#[cfg(feature = "nonproduction-replay-harness")]
use crate::runtime::perception_store::{
    perception_source_fence_key, perception_turn_taint_key,
    PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE, PERCEPTION_SOURCE_FENCE_NAMESPACE,
    PERCEPTION_TURN_TAINT_NAMESPACE,
};
use crate::{
    MemoryCapabilityPolicy, MemoryIdentity, MemoryPrivacyPolicy, MemoryRuntime, MemoryScope,
    MemoryStoreHandle, NoopMemoryAuditSink, ProfileId, StoreBackendConfig, SubjectScopedRuntime,
};
use bm_core::memory::{
    AttributionConfidence, PerceptionModality, PerceptionSource, SubjectAttribution,
    VisualClassification, VisualFrame, VisualFrameStream, VisualImage, VisualMediaUnit,
    VisualSensitivity,
};

fn tiny_png(len: usize) -> Vec<u8> {
    let hex = "89504e470d0a1a0a0000000d49484452000000010000000108060000001f15c4890000000d49444154789c63f8cfc0f01f00050001ff89993d1d0000000049454e44ae426082";
    let mut bytes: Vec<u8> = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect();
    bytes.resize(len.max(bytes.len()), 0xCD);
    bytes
}

fn camera_snapshot(
    rev: u64,
    auth_gen: u64,
    state: PerceptionCapabilityState,
) -> VisualToolRegistrySnapshot {
    VisualToolRegistrySnapshot::new(
        PerceptionCapabilitySnapshot {
            host_id: "host-1".into(),
            device_id: "cam-0".into(),
            sensor_id: "camera".into(),
            tool_id: "cam-tool".into(),
            tool_registry_revision: rev,
            authorization_generation: auth_gen,
            state,
            unavailable_reason: (state != PerceptionCapabilityState::Available)
                .then_some(bm_core::memory::PerceptionUnavailableReason::ToolUnavailable),
            visual_forms: vec![VisualCaptureForm::Image, VisualCaptureForm::FrameStream],
        },
        PerceptionRetentionCeiling::DurableMedia,
        state == PerceptionCapabilityState::Available,
    )
}

fn image_envelope(
    input_id: &str,
    source_key: PerceptionSourceKey,
    scope: PerceptionScope,
    revoke_epoch: u64,
    bytes: Vec<u8>,
) -> PerceptionInputEnvelope<VisualInput> {
    PerceptionInputEnvelope {
        input_id: input_id.into(),
        modality: PerceptionModality::Visual,
        source: PerceptionSource {
            key: source_key,
            kind: PerceptionSourceKind::HostVisualObservation,
            source_ref: PerceptionSourceRef::Sensor {
                sensor_id: "camera".into(),
            },
        },
        scope,
        time: PerceptionTime {
            observed_at_unix_ms: Some(1_000),
            presented_at_unix_ms: 1_000,
        },
        revoke_epoch,
        payload: VisualInput::Image(VisualImage {
            media: VisualMediaUnit::new("image/png", bytes).unwrap(),
            width: 1,
            height: 1,
            derivation: None,
        }),
    }
}

fn scope_for(
    space: &str,
    subject: &str,
    session_id: &str,
    turn_id: Option<&str>,
) -> PerceptionScope {
    PerceptionScope {
        memory_space_id: space.into(),
        subject_id: subject.into(),
        relationship_id: None,
        session_id: session_id.into(),
        turn_id: turn_id.map(str::to_string),
        step_id: None,
    }
}

fn sample_observation(
    input_id: &str,
    source_key: PerceptionSourceKey,
    scope: PerceptionScope,
    request_receipt_digest: &str,
    inference_body: &[u8],
    text: &str,
) -> VisualObservation {
    VisualObservation {
        input_id: input_id.into(),
        source_key,
        scope,
        revoke_epoch: 0,
        observed_at_unix_ms: Some(1_000),
        text: text.into(),
        search_terms: vec!["mug".into()],
        uncertainty: VisualObservationUncertainty::Low,
        classification: VisualClassification {
            subject_attribution: SubjectAttribution::VerifiedCurrentUser,
            attribution_confidence: AttributionConfidence::High,
            visible_person_count: Some(1),
            third_party_present: false,
            sensitivity: VisualSensitivity::Ordinary,
            minor_present: false,
            sensitive_document_present: false,
            attribution_evidence_refs: vec![format!("sha256:{}", "1".repeat(64))],
            conflicting_evidence: false,
        },
        evidence_origin: VisualEvidenceOrigin::BeetleInference {
            provider_id: "provider-1".into(),
            request_receipt_digest: request_receipt_digest.into(),
            inference_digest: format!("sha256:{:x}", Sha256::digest(inference_body)),
        },
    }
}

fn build_visual_runtime() -> MemoryRuntime {
    let store = MemoryStoreHandle::open_in_memory(
        StoreBackendConfig::in_memory(ProfileId::DesktopMacosEmbeddedSdk).unwrap(),
    )
    .expect("in-memory store");
    let scoped = SubjectScopedRuntime::single_agent_default("owner-default", "agent-main", None)
        .expect("scoped runtime");
    let subject_id = scoped.mounted_subject_id.clone();
    MemoryRuntime::builder()
        .identity(MemoryIdentity::new("agent-main", "owner-default").unwrap())
        .subject_id(subject_id)
        .scoped_runtime(scoped)
        .scope(MemoryScope::new("llm.gateway", "chat-a").unwrap())
        .store(store)
        .capability_policy(MemoryCapabilityPolicy::strict_profile())
        .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
        .audit_sink(Arc::new(NoopMemoryAuditSink))
        .build()
        .expect("build visual runtime")
}

fn default_test_budget() -> bm_core::VisualPerceptionRuntimeBudget {
    bm_core::VisualPerceptionRuntimeBudget {
        max_runtime_media_bytes: 8 * 1024 * 1024,
        max_frames_per_stream: 16,
        max_durable_media_bytes: 2 * 1024 * 1024,
        max_final_request_bytes: 16 * 1024 * 1024,
        max_ephemeral_messages: 16,
        max_ephemeral_text_bytes: 32 * 1024,
        media_ttl_secs: 300,
        ephemeral_ttl_secs: 1800,
        max_tracked_turns: 256,
        turn_state_ttl_secs: 1800,
    }
}

#[test]
fn v09_arc_media_sharing_and_include_media_bytes_flag_preserve_source_ref() {
    let mut state = RuntimePerceptionState {
        budget: default_test_budget(),
        ..Default::default()
    };
    let handle = state
        .register_host("host-1".into(), Some("cam-0".into()))
        .unwrap();
    state
        .set_tool_registry(
            &handle,
            camera_snapshot(1, 1, PerceptionCapabilityState::Available),
        )
        .unwrap();
    let key = PerceptionSourceKey {
        subject_incarnation: 1,
        host_id: "host-1".into(),
        device_id: Some("cam-0".into()),
        source_id: "src-v09".into(),
        source_generation: 1,
    };
    state
        .authorize_source(
            &handle,
            VisualSourceAuthorization {
                source_key: key.clone(),
                source_kind: PerceptionSourceKind::HostVisualObservation,
                revoke_epoch: 0,
                authorization_generation: 1,
                retention_ceiling: PerceptionRetentionCeiling::DurableMedia,
                user_consent_attested: true,
                user_attachment: None,
                audio_free_video_sha256: None,
            },
        )
        .unwrap();
    let env = image_envelope(
        "in-v09",
        key.clone(),
        scope_for(
            "space:owner-default",
            "subject-default",
            "chat-1",
            Some("turn-v09"),
        ),
        0,
        tiny_png(128),
    );
    let scope = env.scope.clone();
    state
        .submit_visual(
            &handle,
            env,
            PerceptionRetentionCeiling::DurableMedia,
            VisualTurnPosition::BeforeFirstAssistant,
            None,
            100,
        )
        .unwrap();
    let active_arc = Arc::clone(&state.active[0].parts[0].bytes);
    let active_sha = state.active[0].parts[0].sha256.clone();

    let auth = VisualInferenceAuthorization {
        recipient_id: "provider-1".into(),
        source_key: key.clone(),
        media_sha256: vec![active_sha.clone()],
        authorization_generation: 1,
        user_consent_attested: true,
    };
    state
        .authorize_inference(&handle, "in-v09", auth, 100)
        .unwrap();
    let receipt_digest = format!("sha256:{}", "b".repeat(64));
    let obs = sample_observation(
        "in-v09",
        key.clone(),
        scope,
        &receipt_digest,
        b"ok",
        "red mug on desk",
    );
    state
        .record_beetle_observation("in-v09", b"ok", &receipt_digest, obs, true, 100)
        .unwrap();

    // 1. Independent intake shares the exact Arc<[u8]> allocation without copying.
    let indep = state.independent_episode_intake("in-v09", 100).unwrap();
    let indep_bytes = indep.media_bytes.as_ref().expect("independent media bytes");
    assert!(Arc::ptr_eq(&active_arc, indep_bytes));
    assert_eq!(indep.episode.media.as_ref().unwrap().sha256, active_sha);

    // 2. Turn episode candidates: true shares Arc<[u8]>; false omits media_bytes
    // while keeping byte-exact `episode.media` and `episode.source_ref()`.
    let prepared = state
        .plan_prepare_turn(&handle, "chat-1", "turn-v09", 0, 100)
        .unwrap()
        .expect("prepared packet");
    let packet = state.apply_prepare_turn(prepared, 100).unwrap();
    let final_req_body = b"final-request-v09".to_vec();
    let receipt = HostVisualDeliveryReceipt {
        packet_id: packet.packet_id.clone(),
        turn_id: "turn-v09".into(),
        final_request_sha256: format!("sha256:{:x}", Sha256::digest(&final_req_body)),
        final_request_body: final_req_body,
        ordered_parts: vec![HostSentVisualPart {
            input_id: "in-v09".into(),
            source_key: key,
            ordinal: 0,
            step_id: None,
            message_index: 0,
            content_index: 0,
            wire_role: ProviderVisualWireRole::User,
            synthetic_user_role: true,
            parent_sha256: active_sha,
            sent_bytes: active_arc.to_vec(),
            transform_steps: Vec::new(),
        }],
    };
    state.attest_host_send(&handle, receipt, 100).unwrap();

    let (ret_with, with_bytes) = state
        .turn_episode_candidates("turn-v09", 100, true)
        .unwrap();
    let (ret_without, without_bytes) = state
        .turn_episode_candidates("turn-v09", 100, false)
        .unwrap();
    assert_eq!(ret_with, ret_without);
    assert_eq!(with_bytes.len(), 1);
    assert_eq!(without_bytes.len(), 1);
    assert!(Arc::ptr_eq(
        &active_arc,
        with_bytes[0]
            .0
            .media_bytes
            .as_ref()
            .expect("media bytes attached")
    ));
    assert!(without_bytes[0].0.media_bytes.is_none());
    assert_eq!(
        with_bytes[0].0.episode.media,
        without_bytes[0].0.episode.media
    );
    assert_eq!(
        with_bytes[0].0.episode.source_ref().unwrap(),
        without_bytes[0].0.episode.source_ref().unwrap()
    );
}

#[cfg(feature = "nonproduction-replay-harness")]
#[test]
fn v10_store_failure_across_all_six_ops_leaves_ram_state_unmodified() {
    let runtime = build_visual_runtime();
    let handle = runtime
        .register_perception_host("host-1", Some("cam-0".into()))
        .unwrap();
    runtime
        .register_visual_tool_snapshot(
            &handle,
            camera_snapshot(1, 1, PerceptionCapabilityState::Available),
        )
        .unwrap();
    let mounted = runtime.scoped_runtime();
    let incarnation = runtime
        .subject_registry()
        .active_ref(runtime.subject_id())
        .unwrap()
        .incarnation;
    let source_ok = PerceptionSourceKey {
        subject_incarnation: incarnation,
        host_id: "host-1".into(),
        device_id: Some("cam-0".into()),
        source_id: "src-ok".into(),
        source_generation: 1,
    };
    let auth_ok = VisualSourceAuthorization {
        source_key: source_ok.clone(),
        source_kind: PerceptionSourceKind::HostVisualObservation,
        revoke_epoch: 0,
        authorization_generation: 1,
        retention_ceiling: PerceptionRetentionCeiling::DurableSemantic,
        user_consent_attested: true,
        user_attachment: None,
        audio_free_video_sha256: None,
    };
    runtime.authorize_visual_source(&handle, auth_ok).unwrap();
    let env_ok = image_envelope(
        "in-ok",
        source_ok.clone(),
        scope_for(
            &runtime.config.memory_space_id,
            runtime.subject_id(),
            runtime.config.scope.conversation_id_or_chat_id(),
            None,
        ),
        0,
        tiny_png(96),
    );
    runtime
        .submit_visual_input(
            &handle,
            env_ok,
            PerceptionRetentionCeiling::DurableSemantic,
            VisualTurnPosition::BeforeFirstAssistant,
            None,
        )
        .unwrap();

    // Corrupt the Store turn-taint entry for `turn-fail` so Phase-2 `mark_visual_turn_taint`
    // fails AFTER Phase-1 validation succeeds for BOTH `submit_visual_input` and `prepare_visual_delivery_with_taint`.
    let platform = &runtime.config.store_platform;
    let bad_taint_key = perception_turn_taint_key(
        &runtime.config.memory_space_id,
        &mounted.mounted_subject_id,
        incarnation,
        runtime.config.scope.conversation_id_or_chat_id(),
        "turn-fail",
    )
    .unwrap();
    platform
        .storage()
        .commit(
            crate::storage::types::WriteBatch::new("corrupt-bad-taint")
                .with_privilege(crate::storage::types::WritePrivilege::Standard)
                .with_mutation(crate::storage::types::Mutation::PutJson {
                    namespace: PERCEPTION_TURN_TAINT_NAMESPACE.to_string(),
                    key: bad_taint_key,
                    value: serde_json::json!({ "corrupted": true }),
                }),
        )
        .unwrap();

    let source_new = PerceptionSourceKey {
        subject_incarnation: incarnation,
        host_id: "host-1".into(),
        device_id: Some("cam-0".into()),
        source_id: "src-new".into(),
        source_generation: 1,
    };
    let bad_auth_key = perception_source_fence_key(
        &runtime.config.memory_space_id,
        &mounted.mounted_subject_id,
        None,
        &source_new,
    )
    .unwrap();
    platform
        .storage()
        .commit(
            crate::storage::types::WriteBatch::new("corrupt-bad-auth")
                .with_privilege(crate::storage::types::WritePrivilege::Standard)
                .with_mutation(crate::storage::types::Mutation::PutJson {
                    namespace: PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE.to_string(),
                    key: bad_auth_key,
                    value: serde_json::json!({ "corrupted": true }),
                }),
        )
        .unwrap();
    let snapshot_ram = |rt: &MemoryRuntime| {
        let s = rt.perception.lock_state().unwrap();
        (
            s.sources.len(),
            s.source_authorizations.len(),
            s.active.len(),
            s.media_bytes,
            s.packets.len(),
            s.tainted_turns.len(),
            s.next_revision,
            s.tool_registry
                .iter()
                .map(|t| t.capability.tool_registry_revision)
                .collect::<Vec<_>>(),
        )
    };
    let before = snapshot_ram(&runtime);

    // Op 1: submit_visual_input passes auth_checks + Phase-1 plan_submit_visual,
    // then fails in Phase-2 mark_visual_turn_taint -> zero RAM change.
    let env_fail = image_envelope(
        "in-fail",
        source_ok.clone(),
        scope_for(
            &runtime.config.memory_space_id,
            runtime.subject_id(),
            runtime.config.scope.conversation_id_or_chat_id(),
            Some("turn-fail"),
        ),
        0,
        tiny_png(96),
    );
    assert!(runtime
        .submit_visual_input(
            &handle,
            env_fail,
            PerceptionRetentionCeiling::DurableSemantic,
            VisualTurnPosition::BeforeFirstAssistant,
            None,
        )
        .is_err());
    assert_eq!(snapshot_ram(&runtime), before);

    // Op 2: prepare_visual_delivery_with_taint passes auth_checks + Phase-1 plan_prepare_turn,
    // then fails in Phase-2 mark_visual_turn_taint -> zero RAM change.
    assert!(runtime
        .append_visual_delivery(&handle, "turn-fail", 0)
        .is_err());
    assert_eq!(snapshot_ram(&runtime), before);

    // Op 3: authorize_visual_source Phase-2 Store failure -> zero RAM change.
    let auth_new = VisualSourceAuthorization {
        source_key: source_new,
        source_kind: PerceptionSourceKind::HostVisualObservation,
        revoke_epoch: 0,
        authorization_generation: 1,
        retention_ceiling: PerceptionRetentionCeiling::DurableSemantic,
        user_consent_attested: true,
        user_attachment: None,
        audio_free_video_sha256: None,
    };
    assert!(runtime.authorize_visual_source(&handle, auth_new).is_err());
    assert_eq!(snapshot_ram(&runtime), before);

    // Corrupt fence AFTER Ops 1-3 so Ops 4-6 fail specifically in Phase-2 fence writes.
    let bad_fence_key = perception_source_fence_key(
        &runtime.config.memory_space_id,
        &mounted.mounted_subject_id,
        None,
        &source_ok,
    )
    .unwrap();
    platform
        .storage()
        .commit(
            crate::storage::types::WriteBatch::new("corrupt-bad-fence")
                .with_privilege(crate::storage::types::WritePrivilege::Standard)
                .with_mutation(crate::storage::types::Mutation::PutJson {
                    namespace: PERCEPTION_SOURCE_FENCE_NAMESPACE.to_string(),
                    key: bad_fence_key,
                    value: serde_json::json!({ "corrupted": true }),
                }),
        )
        .unwrap();

    // Op 4: revoke_visual_source Phase-2 Store failure -> zero RAM change.
    assert!(runtime.revoke_visual_source(&handle, "src-ok").is_err());
    assert_eq!(snapshot_ram(&runtime), before);

    // Op 5: clear_perception_session Phase-2 Store failure -> zero RAM change.
    assert!(runtime.clear_perception_session().is_err());
    assert_eq!(snapshot_ram(&runtime), before);

    // Op 6: revoke_all_current_visual_sources Phase-2 Store failure -> zero RAM change.
    let unavail =
        vec![camera_snapshot(2, 1, PerceptionCapabilityState::PresentUnavailable).capability];
    assert!(runtime.revoke_all_current_visual_sources(unavail).is_err());
    assert_eq!(snapshot_ram(&runtime), before);
}

#[test]
fn v11_trap_c_live_observation_refresh_batch_lock_order_and_frame_stream_dedup() {
    let coordinator = Arc::new(PerceptionStateCoordinator::default());
    let key = PerceptionSourceKey {
        subject_incarnation: 1,
        host_id: "host-1".into(),
        device_id: Some("cam-0".into()),
        source_id: "src-stream".into(),
        source_generation: 1,
    };
    let scope = PerceptionScope {
        memory_space_id: "space:owner-default".into(),
        subject_id: "subject-default".into(),
        relationship_id: None,
        session_id: "chat-1".into(),
        turn_id: None,
        step_id: None,
    };
    let (handle, part_shas, single_sha) = {
        let mut state = coordinator.lock_state().unwrap();
        state.budget = default_test_budget();
        let h = state
            .register_host("host-1".into(), Some("cam-0".into()))
            .unwrap();
        state
            .set_tool_registry(
                &h,
                camera_snapshot(1, 1, PerceptionCapabilityState::Available),
            )
            .unwrap();
        state
            .authorize_source(
                &h,
                VisualSourceAuthorization {
                    source_key: key.clone(),
                    source_kind: PerceptionSourceKind::HostVisualObservation,
                    revoke_epoch: 0,
                    authorization_generation: 1,
                    retention_ceiling: PerceptionRetentionCeiling::DurableMedia,
                    user_consent_attested: true,
                    user_attachment: None,
                    audio_free_video_sha256: None,
                },
            )
            .unwrap();
        let img = VisualImage {
            media: VisualMediaUnit::new("image/png", tiny_png(80)).unwrap(),
            width: 1,
            height: 1,
            derivation: None,
        };
        let env = PerceptionInputEnvelope {
            input_id: "in-stream".into(),
            modality: PerceptionModality::Visual,
            source: PerceptionSource {
                key: key.clone(),
                kind: PerceptionSourceKind::HostVisualObservation,
                source_ref: PerceptionSourceRef::Sensor {
                    sensor_id: "camera".into(),
                },
            },
            scope: scope.clone(),
            time: PerceptionTime {
                observed_at_unix_ms: Some(1_000),
                presented_at_unix_ms: 1_000,
            },
            revoke_epoch: 0,
            payload: VisualInput::FrameStream(VisualFrameStream {
                stream_id: "stream-1".into(),
                stopped: false,
                frames: (1..=4)
                    .map(|seq| VisualFrame {
                        sequence: seq,
                        observed_at_unix_ms: 1_000 + seq,
                        image: img.clone(),
                    })
                    .collect(),
            }),
        };
        state
            .submit_visual(
                &h,
                env,
                PerceptionRetentionCeiling::DurableMedia,
                VisualTurnPosition::BeforeFirstAssistant,
                None,
                100,
            )
            .unwrap();
        let env_single = image_envelope("in-single", key.clone(), scope.clone(), 0, tiny_png(84));
        state
            .submit_visual(
                &h,
                env_single,
                PerceptionRetentionCeiling::DurableMedia,
                VisualTurnPosition::BeforeFirstAssistant,
                None,
                100,
            )
            .unwrap();
        let shas = state.active[0]
            .parts
            .iter()
            .map(|p| p.sha256.clone())
            .collect::<Vec<_>>();
        let single_sha = state.active[1].parts[0].sha256.clone();
        (h, shas, single_sha)
    };

    // Phase 1: plan_prepare_turn deduplicates 4 frames of `in-stream` + 1 frame of `in-single`
    // into 2 auth checks (not 5!).
    let prepared = {
        let state = coordinator.lock_state().unwrap();
        let plan = state
            .plan_prepare_turn(&handle, "chat-1", "turn-trap-c", 0, 100)
            .unwrap()
            .expect("prepared stream packet");
        assert_eq!(plan.packet.parts.len(), 5);
        assert_eq!(plan.auth_checks.len(), 2);
        let dedup = state
            .collect_dedup_auth_checks(
                plan.packet
                    .parts
                    .iter()
                    .map(|p| (p.input_id.as_str(), &p.source_key)),
                "missing",
            )
            .unwrap();
        assert_eq!(dedup.len(), 2);
        plan
    };

    // Trap C interleave: concurrent observation + retain_media + independent_persisted update while `state` is unlocked!
    {
        let mut state = coordinator.lock_state().unwrap();
        state
            .authorize_inference(
                &handle,
                "in-stream",
                VisualInferenceAuthorization {
                    recipient_id: "provider-1".into(),
                    source_key: key.clone(),
                    media_sha256: part_shas,
                    authorization_generation: 1,
                    user_consent_attested: true,
                },
                100,
            )
            .unwrap();
        let receipt_digest = format!("sha256:{}", "e".repeat(64));
        let obs = sample_observation(
            "in-stream",
            key.clone(),
            scope.clone(),
            &receipt_digest,
            b"obs",
            "concurrent observation survives Phase-2",
        );
        state
            .record_beetle_observation("in-stream", b"obs", &receipt_digest, obs, false, 100)
            .unwrap();
        state.mark_independent_persisted("in-stream").unwrap();

        state
            .authorize_inference(
                &handle,
                "in-single",
                VisualInferenceAuthorization {
                    recipient_id: "provider-1".into(),
                    source_key: key.clone(),
                    media_sha256: vec![single_sha],
                    authorization_generation: 1,
                    user_consent_attested: true,
                },
                100,
            )
            .unwrap();
        let obs_single = sample_observation(
            "in-single",
            key,
            scope,
            &receipt_digest,
            b"obs-single",
            "single image retains media across Phase-2",
        );
        state
            .record_beetle_observation(
                "in-single",
                b"obs-single",
                &receipt_digest,
                obs_single,
                true,
                100,
            )
            .unwrap();
        state.mark_independent_persisted("in-single").unwrap();
    }

    // Phase 3: apply_prepare_turn refreshes live observation/retain_media/independent_persisted!
    {
        let mut state = coordinator.lock_state().unwrap();
        state.apply_prepare_turn(prepared, 100).unwrap();
        let taints = state.tainted_turns.get("turn-trap-c").unwrap();
        let stream_taint = taints.iter().find(|t| t.input_id == "in-stream").unwrap();
        assert_eq!(
            stream_taint.observation.as_ref().map(|o| o.text.as_str()),
            Some("concurrent observation survives Phase-2")
        );
        assert!(stream_taint.independent_persisted);
        let single_taint = taints.iter().find(|t| t.input_id == "in-single").unwrap();
        assert_eq!(
            single_taint.observation.as_ref().map(|o| o.text.as_str()),
            Some("single image retains media across Phase-2")
        );
        assert!(single_taint.retain_media);
        assert!(single_taint.independent_persisted);
    }

    // Trap D: BatchPerception acquires mutation_gate -> state and releases both cleanly on drop
    // while serializing concurrent gate contenders without deadlock.
    let batch = BatchPerception::begin(&coordinator, ["turn-trap-c"].into_iter()).unwrap();
    let contender = Arc::clone(&coordinator);
    let (tx, rx) = std::sync::mpsc::channel();
    let thread = std::thread::spawn(move || {
        let _gate = contender.lock_mutation_gate().unwrap();
        let state = contender.lock_state().unwrap();
        tx.send(state.active.len()).unwrap();
    });
    // Contender must remain blocked while BatchPerception holds mutation_gate.
    assert!(rx.recv_timeout(Duration::from_millis(30)).is_err());
    drop(batch);
    let active_len = rx
        .recv_timeout(Duration::from_secs(2))
        .expect("contender must unblock after BatchPerception drop");
    assert_eq!(active_len, 2);
    thread.join().unwrap();
}

#[test]
fn v14_verify_turn_external_content_manifest_indexed_and_binary_search_parity() {
    let runtime = build_visual_runtime();
    let handle = runtime
        .register_perception_host("host-1", Some("cam-0".into()))
        .unwrap();
    runtime
        .register_visual_tool_snapshot(
            &handle,
            camera_snapshot(1, 1, PerceptionCapabilityState::Available),
        )
        .unwrap();
    let incarnation = runtime
        .subject_registry()
        .active_ref(runtime.subject_id())
        .unwrap()
        .incarnation;
    let source_key = PerceptionSourceKey {
        subject_incarnation: incarnation,
        host_id: "host-1".into(),
        device_id: Some("cam-0".into()),
        source_id: "src-v14".into(),
        source_generation: 1,
    };
    runtime
        .authorize_visual_source(
            &handle,
            VisualSourceAuthorization {
                source_key: source_key.clone(),
                source_kind: PerceptionSourceKind::HostVisualObservation,
                revoke_epoch: 0,
                authorization_generation: 1,
                retention_ceiling: PerceptionRetentionCeiling::DurableSemantic,
                user_consent_attested: true,
                user_attachment: None,
                audio_free_video_sha256: None,
            },
        )
        .unwrap();
    let env = image_envelope(
        "in-v14",
        source_key.clone(),
        scope_for(
            &runtime.config.memory_space_id,
            runtime.subject_id(),
            runtime.config.scope.conversation_id_or_chat_id(),
            Some("turn-v14"),
        ),
        0,
        tiny_png(96),
    );
    runtime
        .submit_visual_input(
            &handle,
            env,
            PerceptionRetentionCeiling::DurableSemantic,
            VisualTurnPosition::BeforeFirstAssistant,
            None,
        )
        .unwrap();
    let packet = runtime
        .append_visual_delivery(&handle, "turn-v14", 0)
        .unwrap()
        .expect("visual packet");
    let req_body = b"v14-final-request".to_vec();
    let req_sha = format!("sha256:{:x}", Sha256::digest(&req_body));
    let receipt = HostVisualDeliveryReceipt {
        packet_id: packet.packet_id.clone(),
        turn_id: "turn-v14".into(),
        final_request_sha256: req_sha.clone(),
        final_request_body: req_body,
        ordered_parts: vec![HostSentVisualPart {
            input_id: "in-v14".into(),
            source_key: source_key.clone(),
            ordinal: 0,
            step_id: None,
            message_index: 0,
            content_index: 0,
            wire_role: ProviderVisualWireRole::User,
            synthetic_user_role: true,
            parent_sha256: packet.parts[0].sha256.clone(),
            sent_bytes: packet.parts[0].bytes().to_vec(),
            transform_steps: Vec::new(),
        }],
    };
    runtime.attest_visual_delivery(&handle, receipt).unwrap();

    // Register one replayed visual use in the same turn.
    let replayed_source = PerceptionEpisodeSourceRef {
        memory_space_id: runtime.config.memory_space_id.clone(),
        subject_id: runtime.subject_id().into(),
        relationship_id: None,
        source: source_key,
        revoke_epoch: 0,
        episode_id: "ep-replayed-v14".into(),
        content_digest: format!("sha256:{}", "9".repeat(64)),
    };
    let replayed_owner = PerceptionReplayOwnerV1::LongTermMemory {
        owner_id: "ltm-v14".into(),
        owner_revision: 1,
    };
    {
        let now_secs = runtime.config.clock.now_secs();
        let mut state = runtime.perception.lock_state().unwrap();
        let (slot, _) = state
            .replay_receipts
            .get_or_insert_default_bounded("turn-v14", now_secs, 256, 1800);
        slot.unwrap().uses.push(VisualReplayUse {
            source: replayed_source.clone(),
            owner: replayed_owner,
        });
    }
    let replay_scope = runtime.visual_authorization_scope(Some("turn-v14"));
    runtime
        .mark_visual_turn_taint(
            &replay_scope,
            &replayed_source.source,
            &replayed_source.episode_id,
            replayed_source.revoke_epoch,
            PerceptionRetentionCeiling::DurableSemantic,
            runtime.config.clock.now_secs().max(1),
        )
        .unwrap();

    let mut uses = runtime
        .prepare_turn_visual_external_uses(&handle, "turn-v14", Some(&req_sha))
        .unwrap();
    assert_eq!(uses.len(), 2);
    let other_req = format!("sha256:{}", "0".repeat(64));
    let mut request_sha256 = vec![other_req.clone(), req_sha.clone()];
    request_sha256.sort();

    let valid_manifest = TranscriptExternalContentManifestV1 {
        completeness: bm_core::memory::ExternalContentCompletenessV1::HostAttestedComplete,
        request_sha256: request_sha256.clone(),
        uses: uses.clone(),
    };
    runtime
        .verify_turn_external_content_manifest("turn-v14", &valid_manifest)
        .expect("valid manifest with visual + replayed must pass");

    // 1. Mismatched receipt_digest on Visual use -> rejected.
    let mut bad_visual = valid_manifest.clone();
    for u in &mut bad_visual.uses {
        if let TranscriptExternalContentUseV1::Visual { receipt_digest, .. } = u {
            *receipt_digest = format!("sha256:{}", "f".repeat(64));
        }
    }
    assert!(runtime
        .verify_turn_external_content_manifest("turn-v14", &bad_visual)
        .is_err());

    // 2. Mismatched owner on ReplayedVisual use -> rejected.
    let mut bad_replay = valid_manifest.clone();
    for u in &mut bad_replay.uses {
        if let TranscriptExternalContentUseV1::ReplayedVisual { owner, .. } = u {
            *owner = PerceptionReplayOwnerV1::LongTermMemory {
                owner_id: "ltm-wrong".into(),
                owner_revision: 99,
            };
        }
    }
    assert!(runtime
        .verify_turn_external_content_manifest("turn-v14", &bad_replay)
        .is_err());

    // 3. request_sha256 absent from sorted manifest.request_sha256 (binary_search negative) -> rejected.
    let mut missing_req = valid_manifest.clone();
    missing_req.request_sha256 = vec![other_req];
    assert!(runtime
        .verify_turn_external_content_manifest("turn-v14", &missing_req)
        .is_err());

    // 4. Omitting one visual source -> rejected.
    uses.pop();
    let omitted = TranscriptExternalContentManifestV1 {
        completeness: bm_core::memory::ExternalContentCompletenessV1::HostAttestedComplete,
        request_sha256,
        uses,
    };
    assert!(runtime
        .verify_turn_external_content_manifest("turn-v14", &omitted)
        .is_err());
}

#[test]
fn v15_apply_prepare_turn_rejects_expired_input_and_prune_sweeps_orphan_sdk_prepared_packets() {
    let mut state = RuntimePerceptionState::default();
    state.budget.max_runtime_media_bytes = 64 * 1024;
    state.budget.max_frames_per_stream = 8;
    state.budget.max_tracked_turns = 16;
    state.budget.media_ttl_secs = 10;
    state.budget.turn_state_ttl_secs = 0; // infinite turn TTL proves orphan sweep does not rely on turn TTL
    let handle = state
        .register_host("host-1".into(), Some("cam-0".into()))
        .unwrap();
    state
        .set_tool_registry(
            &handle,
            camera_snapshot(1, 1, PerceptionCapabilityState::Available),
        )
        .unwrap();
    let key = PerceptionSourceKey {
        subject_incarnation: 1,
        host_id: "host-1".into(),
        device_id: Some("cam-0".into()),
        source_id: "src-v15".into(),
        source_generation: 1,
    };
    let scope = scope_for("space:owner-default", "subject-default", "chat-1", None);
    state
        .authorize_source(
            &handle,
            VisualSourceAuthorization {
                source_key: key.clone(),
                source_kind: PerceptionSourceKind::HostVisualObservation,
                revoke_epoch: 0,
                authorization_generation: 1,
                retention_ceiling: PerceptionRetentionCeiling::DurableMedia,
                user_consent_attested: true,
                user_attachment: None,
                audio_free_video_sha256: None,
            },
        )
        .unwrap();
    state
        .submit_visual(
            &handle,
            image_envelope("in-exp", key.clone(), scope.clone(), 0, tiny_png(128)),
            PerceptionRetentionCeiling::DurableMedia,
            VisualTurnPosition::BeforeFirstAssistant,
            None,
            100,
        )
        .unwrap();

    // 1. Plan at t=100, then commit after media_ttl_secs elapses (t=120):
    // apply_prepare_turn must reject and leave zero zombie packets and zero tainted_turns!
    let prepared_expired = state
        .plan_prepare_turn(&handle, "chat-1", "turn-exp", 0, 100)
        .unwrap()
        .expect("prepared");
    assert!(state.apply_prepare_turn(prepared_expired, 120).is_err());
    assert!(state.packets.is_empty(), "must not insert zombie packet");
    assert!(
        state.tainted_turns.get("turn-exp").is_none(),
        "must not mutate tainted_turns on rejected commit"
    );

    // 2. Re-submit at t=200, prepare packet, then manually drop active entry and run prune_expired:
    // prune_expired must sweep orphan SdkPrepared packets even when expired active list is empty.
    state
        .submit_visual(
            &handle,
            image_envelope("in-orphan", key, scope, 0, tiny_png(128)),
            PerceptionRetentionCeiling::DurableMedia,
            VisualTurnPosition::BeforeFirstAssistant,
            None,
            200,
        )
        .unwrap();
    let prepared_live = state
        .plan_prepare_turn(&handle, "chat-1", "turn-orphan", 0, 200)
        .unwrap()
        .expect("prepared live");
    let packet = state.apply_prepare_turn(prepared_live, 200).unwrap();
    assert!(state.packets.contains_key(&packet.packet_id));
    state.active.clear();
    state.media_bytes = 0;
    state.prune_expired(201);
    assert!(
        !state.packets.contains_key(&packet.packet_id),
        "prune_expired must sweep orphan SdkPrepared packet"
    );
}

#[test]
fn v16_apply_submit_visual_rejects_dynamic_budget_shrink_without_wiping_active_entries() {
    let mut state = RuntimePerceptionState::default();
    state.budget.max_runtime_media_bytes = 1024;
    state.budget.max_frames_per_stream = 8;
    state.budget.max_tracked_turns = 16;
    state.budget.media_ttl_secs = 60;
    let handle = state
        .register_host("host-1".into(), Some("cam-0".into()))
        .unwrap();
    state
        .set_tool_registry(
            &handle,
            camera_snapshot(1, 1, PerceptionCapabilityState::Available),
        )
        .unwrap();
    let key = PerceptionSourceKey {
        subject_incarnation: 1,
        host_id: "host-1".into(),
        device_id: Some("cam-0".into()),
        source_id: "src-v16".into(),
        source_generation: 1,
    };
    let scope = scope_for("space:owner-default", "subject-default", "chat-1", None);
    state
        .authorize_source(
            &handle,
            VisualSourceAuthorization {
                source_key: key.clone(),
                source_kind: PerceptionSourceKind::HostVisualObservation,
                revoke_epoch: 0,
                authorization_generation: 1,
                retention_ceiling: PerceptionRetentionCeiling::CurrentTurn,
                user_consent_attested: true,
                user_attachment: None,
                audio_free_video_sha256: None,
            },
        )
        .unwrap();
    state
        .submit_visual(
            &handle,
            image_envelope("in-existing", key.clone(), scope.clone(), 0, tiny_png(128)),
            PerceptionRetentionCeiling::CurrentTurn,
            VisualTurnPosition::BeforeFirstAssistant,
            None,
            100,
        )
        .unwrap();
    let existing_bytes = state.media_bytes;

    // Plan a 512-byte submission while max_runtime_media_bytes is 1024.
    let prepared = state
        .plan_submit_visual(
            &handle,
            image_envelope("in-too-big", key, scope, 0, tiny_png(512)),
            PerceptionRetentionCeiling::CurrentTurn,
            VisualTurnPosition::BeforeFirstAssistant,
            None,
            101,
        )
        .unwrap();
    // Simulate dynamic budget shrink during Phase-2 Store I/O.
    state.budget.max_runtime_media_bytes = 256;
    let err = state
        .apply_submit_visual(prepared)
        .expect_err("shrunk budget must reject oversized submission");
    assert!(err.to_string().contains("Runtime budget"), "{err}");
    assert_eq!(
        state.active.len(),
        1,
        "valid existing active entry must NOT be wiped"
    );
    assert_eq!(state.active[0].input_id, "in-existing");
    assert_eq!(state.media_bytes, existing_bytes);
}
