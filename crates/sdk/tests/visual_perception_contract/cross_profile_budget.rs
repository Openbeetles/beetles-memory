use super::*;
use bm_sdk::{
    resolve_memory_capabilities, CapabilityUnavailableReason, ErrorClass, MemoryStoreHandle,
    NonproductionRuntimeBudgetLimits, ProfileId, StoreBackendConfig,
};

fn testable_embedded_profiles() -> Vec<ProfileId> {
    #[cfg(target_os = "linux")]
    {
        vec![
            ProfileId::LinuxDeviceEmbeddedSdk,
            ProfileId::DesktopLinuxEmbeddedSdk,
        ]
    }
    #[cfg(not(target_os = "linux"))]
    {
        vec![support::host_embedded_profile()]
    }
}

fn profile_runtime(
    profile: ProfileId,
    policy: MemoryCapabilityPolicy,
    privacy: MemoryPrivacyPolicy,
) -> MemoryRuntime {
    let store = MemoryStoreHandle::open_in_memory(
        StoreBackendConfig::in_memory(profile).expect("store config"),
    )
    .expect("in-memory store");
    MemoryRuntime::builder()
        .identity(MemoryIdentity::new("agent-main", "owner-default").unwrap())
        .subject_id("subject-default")
        .scoped_runtime(visual_scope())
        .scope(MemoryScope::new("llm.gateway", "chat-a").unwrap())
        .store(store)
        .capability_policy(policy)
        .privacy_policy(privacy)
        .audit_sink(Arc::new(NoopMemoryAuditSink))
        .build()
        .unwrap()
}

fn padded_png(len: usize) -> Vec<u8> {
    let mut bytes = png();
    bytes.resize(len.max(bytes.len()), 0xAB);
    bytes
}

fn camera_image_input(
    input_id: &str,
    turn_id: &str,
    key: PerceptionSourceKey,
    bytes: Vec<u8>,
) -> PerceptionInputEnvelope<VisualInput> {
    let mut env = visual_input(
        input_id,
        turn_id,
        key,
        PerceptionSourceKind::HostVisualObservation,
        PerceptionSourceRef::Sensor {
            sensor_id: "camera".into(),
        },
        None,
    );
    env.payload = VisualInput::Image(VisualImage {
        media: VisualMediaUnit::new("image/png", bytes).unwrap(),
        width: 1,
        height: 1,
        derivation: None,
    });
    env
}

#[test]
fn disabled_policy_returns_capability_unavailable_and_projection_off_allows_management() {
    // Verify LinuxDeviceEmbeddedSdk capability catalog parity on every host OS.
    let mut disabled_policy = MemoryCapabilityPolicy::strict_profile();
    disabled_policy.visual_perception_enabled = false;
    let linux_disabled = resolve_memory_capabilities(
        ProfileId::LinuxDeviceEmbeddedSdk,
        &disabled_policy,
        &MemoryPrivacyPolicy::standard_private_boundary(),
    )
    .unwrap();
    assert!(!linux_disabled.visual_perception.visible);
    assert!(!linux_disabled.visual_perception.config_enabled);

    let requester = primary_human_subject_id("owner-default");
    for profile in testable_embedded_profiles() {
        let rt = profile_runtime(
            profile,
            disabled_policy.clone(),
            MemoryPrivacyPolicy::standard_private_boundary(),
        );
        assert!(!rt.capabilities().visual_perception.visible, "{profile:?}");
        let err = rt.list_visual_memory(&requester).unwrap_err();
        assert_eq!(err.class(), Some(ErrorClass::CapabilityUnavailable));
        assert!(
            matches!(
                err,
                bm_sdk::Error::CapabilityUnavailable {
                    stage: "perception_runtime",
                    capability: "visual_perception",
                    reason: CapabilityUnavailableReason::DisabledByPolicy,
                }
            ),
            "{profile:?}: {err}"
        );

        let no_projection = MemoryPrivacyPolicy {
            prompt_projection_allowed: false,
            ..MemoryPrivacyPolicy::standard_private_boundary()
        };
        let rt_no_proj = profile_runtime(
            profile,
            MemoryCapabilityPolicy::strict_profile(),
            no_projection,
        );
        assert!(
            rt_no_proj.capabilities().visual_perception.visible,
            "{profile:?}"
        );
        assert!(!rt_no_proj.capabilities().projection.visible, "{profile:?}");
        commit_durable_camera_fixture(&rt_no_proj);
        let listed = rt_no_proj.list_visual_memory(&requester).unwrap();
        assert_eq!(listed.len(), 1, "{profile:?}");
        let report = rt_no_proj
            .forget_visual_memory(&requester, listed[0].source.clone(), "op-no-proj-forget")
            .unwrap();
        assert!(!report.replayed);
        assert!(rt_no_proj
            .list_visual_memory(&requester)
            .unwrap()
            .is_empty());
    }
}

#[test]
fn embedded_profiles_share_visual_lifecycle_parity() {
    let requester = primary_human_subject_id("owner-default");
    for profile in testable_embedded_profiles() {
        let rt = profile_runtime(
            profile,
            MemoryCapabilityPolicy::strict_profile(),
            MemoryPrivacyPolicy::standard_private_boundary(),
        );
        assert!(rt.capabilities().visual_perception.visible, "{profile:?}");
        commit_durable_camera_fixture(&rt);
        let listed = rt.list_visual_memory(&requester).unwrap();
        assert_eq!(listed.len(), 1, "{profile:?}");
        let source = listed[0].source.clone();
        let first = rt
            .forbid_visual_source_memory(&requester, source.clone(), "op-parity-forbid")
            .unwrap();
        assert!(!first.replayed, "{profile:?}");
        let replayed = rt
            .forbid_visual_source_memory(&requester, source, "op-parity-forbid")
            .unwrap();
        assert!(replayed.replayed, "{profile:?}");
        assert_eq!(first.receipt, replayed.receipt, "{profile:?}");
        assert!(rt.list_visual_memory(&requester).unwrap().is_empty());
    }
}

#[test]
fn visual_runtime_enforces_frame_runtime_media_and_clamped_durable_budgets() {
    // Tighten store blob_max_bytes to 2 MiB (LinuxDeviceEmbeddedSdk durable ceiling)
    // to verify recompile_store_derived_budgets clamps max_durable_media_bytes live.
    let profile = support::host_embedded_profile();
    let mut store_budget = support::empty_store_platform(profile)
        .runtime_budget()
        .store_budget;
    store_budget.blob_max_bytes = 2 * 1024 * 1024;
    let limits = NonproductionRuntimeBudgetLimits::new()
        .try_with_store_budget_limit(store_budget)
        .unwrap();
    let store = support::empty_store_platform_with_budget(profile, limits);
    let rt = MemoryRuntime::builder()
        .identity(MemoryIdentity::new("agent-main", "owner-default").unwrap())
        .subject_id("subject-default")
        .scoped_runtime(visual_scope())
        .scope(MemoryScope::new("llm.gateway", "chat-a").unwrap())
        .store(store)
        .capability_policy(MemoryCapabilityPolicy::strict_profile())
        .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
        .audit_sink(Arc::new(NoopMemoryAuditSink))
        .build()
        .unwrap();

    let budget = rt.runtime_budget().visual_perception_budget;
    assert_eq!(budget.media_ttl_secs, 300);
    assert_eq!(budget.ephemeral_ttl_secs, 1800);
    assert_eq!(budget.max_durable_media_bytes, 2 * 1024 * 1024);

    let host = rt
        .register_perception_host("host-a", Some("edge-cam".into()))
        .unwrap();
    rt.update_perception_capability(
        &host,
        PerceptionCapabilitySnapshot {
            host_id: "host-a".into(),
            device_id: "edge-cam".into(),
            sensor_id: "camera".into(),
            tool_id: "camera-tool".into(),
            tool_registry_revision: 1,
            authorization_generation: 1,
            state: PerceptionCapabilityState::Available,
            unavailable_reason: None,
            visual_forms: vec![VisualCaptureForm::Image, VisualCaptureForm::FrameStream],
        },
    )
    .unwrap();
    let key = source_key(Some("edge-cam"), "cam-1");
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let tiny_img = VisualImage {
        media: VisualMediaUnit::new("image/png", png()).unwrap(),
        width: 1,
        height: 1,
        derivation: None,
    };

    // 1. Frame stream exceeding max_frames_per_stream is rejected at runtime.
    let mut over_frames = visual_input(
        "over-frames",
        "turn-frames",
        key.clone(),
        PerceptionSourceKind::HostVisualObservation,
        PerceptionSourceRef::Sensor {
            sensor_id: "camera".into(),
        },
        None,
    );
    over_frames.payload = VisualInput::FrameStream(VisualFrameStream {
        stream_id: "stream-1".into(),
        stopped: false,
        frames: (0..=budget.max_frames_per_stream)
            .map(|idx| VisualFrame {
                sequence: (idx + 1) as u64,
                observed_at_unix_ms: now_ms + idx as u64,
                image: tiny_img.clone(),
            })
            .collect(),
    });
    authorize_input(
        &rt,
        &host,
        &over_frames,
        PerceptionRetentionCeiling::CurrentTurn,
    );
    let err = rt
        .submit_visual_input(
            &host,
            over_frames,
            PerceptionRetentionCeiling::CurrentTurn,
            VisualTurnPosition::BeforeFirstAssistant,
            None,
        )
        .unwrap_err();
    assert!(
        err.to_string().contains("stream frame capacity")
            || (budget.max_frames_per_stream >= 64
                && err
                    .to_string()
                    .contains("visual frame stream batch is invalid")),
        "{err}"
    );

    // 2. Frame stream exceeding max_runtime_media_bytes is rejected at runtime.
    let chunk_size = 5 * 1024 * 1024;
    let frame_count = (budget.max_runtime_media_bytes / chunk_size) + 1;
    assert!(frame_count <= budget.max_frames_per_stream);
    let chunk_img = VisualImage {
        media: VisualMediaUnit::new("image/png", padded_png(chunk_size)).unwrap(),
        width: 1,
        height: 1,
        derivation: None,
    };
    let over_runtime_key = source_key(Some("edge-cam"), "cam-runtime");
    let mut over_runtime = visual_input(
        "over-runtime",
        "turn-runtime",
        over_runtime_key,
        PerceptionSourceKind::HostVisualObservation,
        PerceptionSourceRef::Sensor {
            sensor_id: "camera".into(),
        },
        None,
    );
    over_runtime.payload = VisualInput::FrameStream(VisualFrameStream {
        stream_id: "stream-over-bytes".into(),
        stopped: false,
        frames: (0..frame_count)
            .map(|idx| VisualFrame {
                sequence: (idx + 1) as u64,
                observed_at_unix_ms: now_ms + idx as u64,
                image: chunk_img.clone(),
            })
            .collect(),
    });
    authorize_input(
        &rt,
        &host,
        &over_runtime,
        PerceptionRetentionCeiling::CurrentTurn,
    );
    let err = rt
        .submit_visual_input(
            &host,
            over_runtime,
            PerceptionRetentionCeiling::CurrentTurn,
            VisualTurnPosition::BeforeFirstAssistant,
            None,
        )
        .unwrap_err();
    assert!(
        err.to_string().contains("Runtime media capacity")
            || (budget.max_runtime_media_bytes >= 32 * 1024 * 1024
                && err
                    .to_string()
                    .contains("visual input exceeds the media budget")),
        "{err}"
    );

    // 3. Image exceeding clamped max_durable_media_bytes (2 MiB + 1) downgrades
    // to SemanticCandidate rather than persisting oversized durable media.
    let over_durable_bytes = budget.max_durable_media_bytes + 1;
    assert!(over_durable_bytes <= budget.max_runtime_media_bytes);
    let durable_key = source_key(Some("edge-cam"), "cam-durable");
    let over_durable = camera_image_input(
        "over-durable",
        "turn-durable",
        durable_key.clone(),
        padded_png(over_durable_bytes),
    );
    let durable_sha = over_durable.payload.media_parts()[0].sha256.to_string();
    let capture_at = over_durable.time.observed_at_unix_ms.unwrap();
    let capture_context = VisualCaptureContext::new(
        durable_key.clone(),
        VisualDeviceUse::PersonalSingleUser,
        true,
        Some("turn-durable".into()),
        Some(capture_at),
        capture_at,
    )
    .unwrap();
    authorize_input(
        &rt,
        &host,
        &over_durable,
        PerceptionRetentionCeiling::DurableMedia,
    );
    rt.submit_visual_input(
        &host,
        over_durable,
        PerceptionRetentionCeiling::DurableMedia,
        VisualTurnPosition::BeforeFirstAssistant,
        Some(capture_context),
    )
    .unwrap();
    rt.authorize_visual_inference(
        &host,
        "over-durable",
        VisualInferenceAuthorization {
            recipient_id: "local-vision".into(),
            source_key: durable_key,
            media_sha256: vec![durable_sha],
            authorization_generation: 1,
            user_consent_attested: true,
        },
    )
    .unwrap();
    let mut client = VisualInferenceFixture {
        person_count: 1,
        synthetic_user_role: true,
        needs_revisit: true,
        description: "边缘摄像头拍到桌面蓝帽子",
    };
    let decision = rt
        .infer_visual_for_memory("over-durable", &mut client)
        .unwrap();
    assert_eq!(decision, VisualMemoryObservationDecision::SemanticCandidate);
}

#[test]
fn v13_infer_visual_for_memory_aligns_cumulative_media_cap_to_runtime_media_budget() {
    let profile = support::host_embedded_profile();
    let store = support::empty_store_platform(profile);
    let rt = MemoryRuntime::builder()
        .identity(MemoryIdentity::new("agent-main", "owner-default").unwrap())
        .subject_id("subject-default")
        .scoped_runtime(visual_scope())
        .scope(MemoryScope::new("llm.gateway", "chat-a").unwrap())
        .store(store)
        .capability_policy(MemoryCapabilityPolicy::strict_profile())
        .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
        .audit_sink(Arc::new(NoopMemoryAuditSink))
        .build()
        .unwrap();
    let budget = rt.runtime_budget().visual_perception_budget;
    assert!(budget.max_runtime_media_bytes < budget.max_final_request_bytes);

    let host = rt
        .register_perception_host("host-a", Some("edge-cam".into()))
        .unwrap();
    rt.update_perception_capability(
        &host,
        PerceptionCapabilitySnapshot {
            host_id: "host-a".into(),
            device_id: "edge-cam".into(),
            sensor_id: "camera".into(),
            tool_id: "camera-tool".into(),
            tool_registry_revision: 1,
            authorization_generation: 1,
            state: PerceptionCapabilityState::Available,
            unavailable_reason: None,
            visual_forms: vec![VisualCaptureForm::FrameStream],
        },
    )
    .unwrap();
    let key = source_key(Some("edge-cam"), "cam-v13");
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let tiny_img = VisualImage {
        media: VisualMediaUnit::new("image/png", png()).unwrap(),
        width: 1,
        height: 1,
        derivation: None,
    };
    let mut stream = visual_input(
        "v13-two-frames",
        "turn-v13",
        key.clone(),
        PerceptionSourceKind::HostVisualObservation,
        PerceptionSourceRef::Sensor {
            sensor_id: "camera".into(),
        },
        None,
    );
    stream.payload = VisualInput::FrameStream(VisualFrameStream {
        stream_id: "stream-v13".into(),
        stopped: false,
        frames: (1..=2)
            .map(|seq| VisualFrame {
                sequence: seq,
                observed_at_unix_ms: now_ms + seq,
                image: tiny_img.clone(),
            })
            .collect(),
    });
    let shas: Vec<String> = stream
        .payload
        .media_parts()
        .iter()
        .map(|p| p.sha256.to_string())
        .collect();
    authorize_input(
        &rt,
        &host,
        &stream,
        PerceptionRetentionCeiling::DurableSemantic,
    );
    rt.submit_visual_input(
        &host,
        stream,
        PerceptionRetentionCeiling::DurableSemantic,
        VisualTurnPosition::BeforeFirstAssistant,
        None,
    )
    .unwrap();
    rt.authorize_visual_inference(
        &host,
        "v13-two-frames",
        VisualInferenceAuthorization {
            recipient_id: "local-vision".into(),
            source_key: key,
            media_sha256: shas,
            authorization_generation: 1,
            user_consent_attested: true,
        },
    )
    .unwrap();

    struct OverRuntimeCapClient {
        part_len: usize,
    }
    impl BeetleVisualInferenceClient for OverRuntimeCapClient {
        fn infer(
            &mut self,
            request: &BeetleVisualInferenceRequest,
        ) -> bm_sdk::Result<BeetleVisualInferenceResponse> {
            let body = b"v13-sidecar-request".to_vec();
            let sent_bytes = vec![0xABu8; self.part_len];
            Ok(BeetleVisualInferenceResponse {
                recipient_id: request.recipient_id.clone(),
                request_commitment: request.request_commitment.clone(),
                sent_request_body: body.clone(),
                ordered_sent_parts: request
                    .media_parts
                    .iter()
                    .enumerate()
                    .map(|(index, part)| HostSentVisualPart {
                        input_id: part.input_id.clone(),
                        source_key: part.source_key.clone(),
                        ordinal: part.ordinal,
                        step_id: part.step_id.clone(),
                        message_index: 0,
                        content_index: index,
                        wire_role: ProviderVisualWireRole::User,
                        synthetic_user_role: true,
                        parent_sha256: part.sha256.clone(),
                        sent_bytes: sent_bytes.clone(),
                        transform_steps: vec!["reencode".into()],
                    })
                    .collect(),
                response_request_sha256: format!("sha256:{:x}", Sha256::digest(&body)),
                response_body: serde_json::json!({
                    "description": "桌面两帧画面",
                    "search_terms": ["画面"],
                    "uncertainty": "low",
                    "visible_person_count": 0,
                    "third_party_present": false,
                    "sensitivity": "ordinary",
                    "minor_present": false,
                    "sensitive_document_present": false,
                    "conflicting_evidence": false,
                    "needs_revisit": false
                })
                .to_string()
                .into_bytes(),
            })
        }
    }

    // Each part fits `max_runtime_media_bytes`, while the 2-part cumulative size exceeds
    // `max_runtime_media_bytes` yet remains <= `max_final_request_bytes` (must reject symmetrically with attest_host_send).
    let part_len = (budget.max_runtime_media_bytes / 2) + 1024;
    assert!(part_len <= budget.max_runtime_media_bytes);
    assert!(part_len * 2 > budget.max_runtime_media_bytes);
    assert!(part_len * 2 <= budget.max_final_request_bytes);
    let mut client = OverRuntimeCapClient { part_len };
    let err = rt
        .infer_visual_for_memory("v13-two-frames", &mut client)
        .expect_err("cumulative media > max_runtime_media_bytes must be rejected");
    assert!(
        err.to_string().contains("runtime media budget"),
        "unexpected error: {err}"
    );
}
