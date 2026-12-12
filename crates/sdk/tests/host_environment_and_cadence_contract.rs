mod support;

use std::sync::{Arc, Mutex};

use bm_sdk::{
    AutonomyCadenceAvailability, HostEnvironmentProvider, HostEnvironmentSnapshot,
    MemoryCapabilityPolicy, MemoryIdentity, MemoryPrivacyPolicy, MemoryProjectionRequest,
    MemoryRecallTemporalOperation, MemoryRuntime, MemoryScope, PressureLevel,
    ProceduralProjectionBindingV1, Result, RuntimeLifecycleModeInput, StoreBackendConfig,
    AUTONOMY_CADENCE_READOUT_SCHEMA_VERSION,
};

struct SyntheticHostEnvironment(Mutex<Option<HostEnvironmentSnapshot>>);

impl HostEnvironmentProvider for SyntheticHostEnvironment {
    fn current_environment(&self, _unix_secs: u64) -> Result<Option<HostEnvironmentSnapshot>> {
        Ok(self.0.lock().unwrap().clone())
    }
}

fn open_runtime(
    host_env: Option<Arc<dyn HostEnvironmentProvider>>,
    capability_policy: MemoryCapabilityPolicy,
    privacy_policy: MemoryPrivacyPolicy,
) -> MemoryRuntime {
    let store = support::open_memory_store(
        StoreBackendConfig::in_memory(support::host_test_profile()).unwrap(),
    )
    .unwrap();
    let mut builder = MemoryRuntime::builder()
        .identity(MemoryIdentity::new("env-agent", "env-owner").unwrap())
        .scope(MemoryScope::new("local", "env-contract").unwrap())
        .store(store)
        .clock(support::fixed_clock(1_793_254_440))
        .capability_policy(capability_policy)
        .privacy_policy(privacy_policy);
    if let Some(provider) = host_env {
        builder = builder.host_environment_provider(provider);
    }
    builder.build().unwrap()
}

fn project_system_block(runtime: &MemoryRuntime) -> String {
    runtime
        .project(MemoryProjectionRequest {
            binding: ProceduralProjectionBindingV1::Preview,
            temporal_operation: MemoryRecallTemporalOperation::Current,
            user_query: "今天状态如何？".into(),
            system_max_len: 4096,
            recent_messages_limit: 8,
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
            structured_query_facets: Vec::new(),
            tool_registry_refs: Vec::new(),
        })
        .unwrap()
        .provider_payload()
        .system_memory_block()
        .to_owned()
}

#[test]
fn host_environment_provider_grounds_projection_without_leaking_device_counters() {
    let env = Arc::new(SyntheticHostEnvironment(Mutex::new(Some(
        HostEnvironmentSnapshot {
            network_online: Some(true),
            host_user_idle_secs: Some(900),
            host_active_tasks: Some(2),
            inbound_depth: Some(1),
            outbound_depth: Some(0),
            audio_recording: Some(false),
            audio_playing: Some(false),
        },
    ))));
    let runtime = open_runtime(
        Some(env),
        MemoryCapabilityPolicy::strict_profile(),
        MemoryPrivacyPolicy::standard_private_boundary(),
    );
    let block = project_system_block(&runtime);
    assert!(!block.contains("Device/body:"));
    assert!(!block.contains("mem_available_kb"));
    assert!(!block.contains("host_user_idle_secs"));
    assert!(!block.contains("wifi_connected"));
}

#[test]
fn unconfigured_host_environment_does_not_fabricate_resource_tension() {
    let runtime = open_runtime(
        None,
        MemoryCapabilityPolicy::strict_profile(),
        MemoryPrivacyPolicy::standard_private_boundary(),
    );
    let block = project_system_block(&runtime);
    assert!(!block.contains("My current operating resources are limited"));
    assert!(!block.contains("use my current operating resources carefully"));
}

#[test]
fn read_autonomy_cadence_respects_inspection_profile_and_uninitialized_gates() {
    let mut cap = MemoryCapabilityPolicy::strict_profile();
    cap.maintenance_enabled = true;
    let runtime_uninit = open_runtime(
        None,
        cap.clone(),
        MemoryPrivacyPolicy::standard_private_boundary(),
    );
    let readout = runtime_uninit.read_autonomy_cadence().unwrap();
    assert_eq!(
        readout.schema_version,
        AUTONOMY_CADENCE_READOUT_SCHEMA_VERSION
    );
    assert_eq!(
        readout.availability,
        AutonomyCadenceAvailability::StrategyNotInitialized
    );
    assert!(!readout.idle_enabled);
    assert_eq!(readout.idle_interval_secs, None);
    assert_eq!(readout.next_eligible_idle_at, None);

    let json = serde_json::to_string(&readout).unwrap();
    for forbidden in [
        "current_mode",
        "active_priorities",
        "write_policy",
        "next_focus",
        "cadence_reason",
    ] {
        assert!(!json.contains(forbidden));
    }

    let mut denied_privacy = MemoryPrivacyPolicy::standard_private_boundary();
    denied_privacy.operator_inspection_allowed = false;
    let runtime_denied = open_runtime(None, cap.clone(), denied_privacy);
    let denied = runtime_denied.read_autonomy_cadence().unwrap();
    assert_eq!(
        denied.availability,
        AutonomyCadenceAvailability::InspectionDenied
    );
    assert!(!denied.idle_enabled);
    assert_eq!(denied.idle_interval_secs, None);
    assert_eq!(denied.last_autonomy_run_at, None);

    let mut disabled_cap = MemoryCapabilityPolicy::strict_profile();
    disabled_cap.maintenance_enabled = false;
    let runtime_disabled = open_runtime(
        None,
        disabled_cap,
        MemoryPrivacyPolicy::standard_private_boundary(),
    );
    let disabled = runtime_disabled.read_autonomy_cadence().unwrap();
    assert_eq!(
        disabled.availability,
        AutonomyCadenceAvailability::ProfileDisabled
    );
    assert!(!disabled.idle_enabled);
}

#[test]
fn run_idle_self_runtime_tick_enforces_short_circuits_and_executes_with_new_material() {
    exercise_idle_tick(false);
}

#[test]
fn idle_rechecks_soul_withdrawal_between_model_call_and_http() {
    exercise_idle_tick(true);
}

fn exercise_idle_tick(withdraw_before_http: bool) {
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

    use bm_core::llm::{
        LlmClient, LlmHttpClient, LlmModelCompat, LlmResponse, Message, StopReason,
        ToolChoicePolicy, ToolSpec,
    };
    use bm_core::memory::MemoryEvidenceAuthority;
    use bm_sdk::{
        primary_human_subject_id, AuthorizedGovernanceEnvelope, AutonomyIdleDisposition,
        CanonicalTurnDelta, ConversationScope, GovernanceEgressAuthority,
        GovernanceExecutionOperation, GovernanceExecutionPort, GovernanceExecutionPortFailure,
        ImmutableGovernanceExecutionBinding, IngressKind, MemoryClock,
        MemoryGovernanceBindingInstallRequest, MemoryIdleSelfRuntimeRequest, MemoryLearningEngine,
        MemoryTurnDeliveryStatus, MemoryTurnFinalizeRequest, MemoryTurnProtocol, MemoryTurnSource,
        PostTurnGovernanceProviderProtocolV1, PostTurnLearningInputV3,
        SubjectSoulFoundingCharterSeedV1, SubjectSoulProvisionIntentV1, TranscriptAssistantMessage,
        TranscriptInputMessage,
    };

    struct MutableClock(Arc<AtomicU64>);
    impl MemoryClock for MutableClock {
        fn now_secs(&self) -> u64 {
            self.0.load(Ordering::Relaxed)
        }
    }

    struct PanicLlmClient;
    impl LlmClient for PanicLlmClient {
        fn model_compat(&self) -> LlmModelCompat {
            LlmModelCompat::default()
        }
        fn chat(
            &self,
            _: &mut dyn LlmHttpClient,
            system: &str,
            _: &[Message],
            _: Option<&[ToolSpec]>,
            _: ToolChoicePolicy,
        ) -> Result<LlmResponse> {
            panic!("LLM must not be invoked when idle short-circuit applies; system={system}");
        }
    }

    struct ScriptedGovernanceLlm {
        saw_idle_world_update: Arc<AtomicBool>,
    }
    impl LlmClient for ScriptedGovernanceLlm {
        fn model_compat(&self) -> LlmModelCompat {
            LlmModelCompat::default()
        }
        fn chat(
            &self,
            _: &mut dyn LlmHttpClient,
            system: &str,
            messages: &[Message],
            _: Option<&[ToolSpec]>,
            _: ToolChoicePolicy,
        ) -> Result<LlmResponse> {
            let content = if system.contains("persona interpretation") {
                r#"{"decision":"no_change"}"#
            } else if system.contains("private garden") {
                "null"
            } else if system.contains("private autonomy strategy") {
                r#"{"current_mode":"steady","active_priorities":"watch host","write_policy":"compact","next_focus":"environment","cadence_reason":"hourly check","self_model_tendency":"retain","private_docs_tendency":"retain","private_garden_tendency":"retain","idle_enabled":true,"idle_interval_secs":900}"#
            } else if system.contains("private world-sense") {
                let prompt = messages
                    .iter()
                    .map(|m| m.content.as_str())
                    .collect::<Vec<_>>()
                    .join("\n");
                if prompt.contains("latest_system_event_age_secs=") {
                    self.saw_idle_world_update.store(true, Ordering::SeqCst);
                }
                r#"{"current_scene":"quiet host","body_state":"nominal","social_field":"owner idle","world_changes":"daemon restarted worker","external_focus":"none"}"#
            } else if system.contains("inward autonomy runtime") {
                "{}"
            } else {
                "[]"
            };
            Ok(LlmResponse {
                content: content.to_string(),
                stop_reason: StopReason::EndTurn,
                tool_calls: None,
            })
        }
    }

    struct Port<'a>(&'a ScriptedGovernanceLlm);
    impl GovernanceExecutionPort for Port<'_> {
        fn execute(
            &mut self,
            _: &AuthorizedGovernanceEnvelope,
            _: &ImmutableGovernanceExecutionBinding,
            egress: &GovernanceEgressAuthority,
            operation: &mut dyn GovernanceExecutionOperation,
        ) -> std::result::Result<(), GovernanceExecutionPortFailure> {
            egress
                .revalidate_before_egress()
                .map_err(GovernanceExecutionPortFailure::Other)?;
            operation
                .run(&mut support::StaticHttpClient, self.0)
                .map_err(GovernanceExecutionPortFailure::Other)
        }
    }

    let now = Arc::new(AtomicU64::new(1_800_000_000));
    let store = support::open_memory_store(
        StoreBackendConfig::in_memory(support::host_test_profile()).unwrap(),
    )
    .unwrap();
    let mut cap = MemoryCapabilityPolicy::strict_profile();
    cap.maintenance_enabled = true;
    let runtime = Arc::new(
        MemoryRuntime::builder()
            .identity(MemoryIdentity::new("idle-agent", "idle-owner").unwrap())
            .scope(MemoryScope::new("local", "idle-contract").unwrap())
            .store(store.clone())
            .clock(Arc::new(MutableClock(Arc::clone(&now))))
            .capability_policy(cap)
            .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
            .build()
            .unwrap(),
    );

    // 1. Before Soul & strategy exist: SkippedDisabled with zero LLM calls.
    let disabled_report = runtime
        .run_idle_self_runtime_tick(
            &mut support::StaticHttpClient,
            &PanicLlmClient,
            MemoryIdleSelfRuntimeRequest::default(),
        )
        .unwrap();
    assert_eq!(
        disabled_report.disposition,
        AutonomyIdleDisposition::SkippedDisabled
    );

    // Provision Founding Soul and seed AutonomyStrategy + WorldSense via one post-turn cycle.
    runtime
        .provision_subject_soul(SubjectSoulProvisionIntentV1::Founding {
            operation_id: "idle-founding-1".to_string(),
            human_actor_subject_id: primary_human_subject_id("idle-owner"),
            charter: Box::new(
                SubjectSoulFoundingCharterSeedV1 {
                    identity_anchor: Some("steady host assistant".to_string()),
                    character_tendencies: vec!["direct".to_string()],
                    priority_constitution: vec!["truthfulness".to_string()],
                    non_negotiables: vec!["protect private material".to_string()],
                    default_response_mode: Some("direct".to_string()),
                    default_initiative_posture: None,
                    default_relationship_posture: None,
                    boundary_doctrine: None,
                    truth_seeking_commitment: None,
                    self_preservation_doctrine: None,
                    repair_doctrine: None,
                    change_principle: None,
                }
                .canonicalize()
                .unwrap(),
            ),
            source_asserted_at: Some(1_799_999_900),
        })
        .unwrap();
    runtime
        .install_governance_binding(MemoryGovernanceBindingInstallRequest {
            source_owner_id: "idle-host".into(),
            source_config_id: "single-provider".into(),
            source_revision: 1,
            protocol: PostTurnGovernanceProviderProtocolV1::OllamaNative,
            endpoint: "http://127.0.0.1:11434/api".into(),
            model_id: "synthetic".into(),
            credential_reference: None,
            request_timeout_ms: 30_000,
            max_input_tokens: 8192,
            max_output_tokens: 2048,
            provider_permission_generation: 1,
        })
        .unwrap();

    let proj = runtime
        .project(MemoryProjectionRequest {
            binding: ProceduralProjectionBindingV1::Turn {
                turn_id: "seed-turn-1".into(),
            },
            temporal_operation: MemoryRecallTemporalOperation::Current,
            user_query: "Start monitoring host health.".into(),
            system_max_len: 4096,
            recent_messages_limit: 8,
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
            structured_query_facets: Vec::new(),
            tool_registry_refs: Vec::new(),
        })
        .unwrap();
    let mut learning = PostTurnLearningInputV3::empty();
    learning.selection_receipt = Some(proj.report().selection_receipt().unwrap().clone());
    runtime
        .finalize_turn(MemoryTurnFinalizeRequest {
            turn: CanonicalTurnDelta {
                turn_id: "seed-turn-1".into(),
                conversation: ConversationScope {
                    channel: "local".into(),
                    chat_id: "idle-contract".into(),
                    conversation_id: Some("idle-contract".into()),
                },
                subject: runtime.subject_id().into(),
                delivery_status: MemoryTurnDeliveryStatus::Delivered,
                source: MemoryTurnSource {
                    ingress: IngressKind::User,
                    channel: "local".into(),
                    provider: None,
                    protocol: MemoryTurnProtocol::Native,
                    endpoint: None,
                    model_alias: None,
                    model_resolved: None,
                    request_id: None,
                    client_conversation_hint: None,
                },
                actor: None,
                input_messages: vec![TranscriptInputMessage::user(
                    "Start monitoring host health and summarize our priorities clearly.",
                )],
                assistant_messages: vec![TranscriptAssistantMessage::complete(
                    TranscriptInputMessage::assistant(
                        "I will watch host health and keep priorities concise.",
                    ),
                )],
                tool_observations: Vec::new(),
                external_content_used: false,
                candidate_ids: Vec::new(),
            },
            learning,
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
        })
        .unwrap();

    let saw_idle_world_update = Arc::new(AtomicBool::new(false));
    let scripted = ScriptedGovernanceLlm {
        saw_idle_world_update: Arc::clone(&saw_idle_world_update),
    };
    let mut port = Port(&scripted);
    let _ = MemoryLearningEngine::attach(Arc::clone(&runtime))
        .unwrap()
        .run_due_cycle(
            bm_sdk::MemoryLearningCycleRequest {
                lease_owner: "seed-worker".into(),
                lease_duration_secs: 60,
            },
            &mut port,
        )
        .unwrap();

    let seeded_cadence = runtime.read_autonomy_cadence().unwrap();
    assert_eq!(
        seeded_cadence.availability,
        AutonomyCadenceAvailability::Ready
    );
    assert!(seeded_cadence.idle_enabled);
    assert_eq!(seeded_cadence.idle_interval_secs, Some(900));
    assert_eq!(seeded_cadence.last_autonomy_run_at, Some(1_800_000_000));
    assert_eq!(seeded_cadence.next_eligible_idle_at, Some(1_800_000_900));

    // 2. PressureLevel::Critical yields with zero LLM calls and updates readout disposition.
    now.store(1_800_000_100, Ordering::Relaxed);
    let yielded = runtime
        .run_idle_self_runtime_tick(
            &mut support::StaticHttpClient,
            &PanicLlmClient,
            MemoryIdleSelfRuntimeRequest {
                pressure: PressureLevel::Critical,
                ..MemoryIdleSelfRuntimeRequest::default()
            },
        )
        .unwrap();
    assert_eq!(
        yielded.disposition,
        AutonomyIdleDisposition::YieldedPressure
    );
    assert_eq!(
        runtime
            .read_autonomy_cadence()
            .unwrap()
            .last_cycle_disposition,
        Some(AutonomyIdleDisposition::YieldedPressure)
    );

    // 3. Within cooldown window: SkippedCooldown with zero LLM calls.
    let cooldown = runtime
        .run_idle_self_runtime_tick(
            &mut support::StaticHttpClient,
            &PanicLlmClient,
            MemoryIdleSelfRuntimeRequest::default(),
        )
        .unwrap();
    assert_eq!(
        cooldown.disposition,
        AutonomyIdleDisposition::SkippedCooldown
    );
    assert_eq!(cooldown.next_eligible_idle_at, Some(1_800_000_900));

    // 4a. Advance into settled long-idle buckets and absorb the transition once.
    now.store(1_800_007_600, Ordering::Relaxed);
    let settled = runtime
        .run_idle_self_runtime_tick(
            &mut support::StaticHttpClient,
            &scripted,
            MemoryIdleSelfRuntimeRequest::default(),
        )
        .unwrap();
    assert_eq!(settled.disposition, AutonomyIdleDisposition::Executed);
    assert!(settled.world_sense_updated);

    // 4b. Past cooldown, same UTC day and idle buckets, no new activity: SkippedNoMaterial with zero LLM calls.
    now.store(1_800_008_600, Ordering::Relaxed);
    let no_material = runtime
        .run_idle_self_runtime_tick(
            &mut support::StaticHttpClient,
            &PanicLlmClient,
            MemoryIdleSelfRuntimeRequest::default(),
        )
        .unwrap();
    assert_eq!(
        no_material.disposition,
        AutonomyIdleDisposition::SkippedNoMaterial
    );

    // 5. Commit a cross-channel SystemEvent turn -> triggers world snapshot change + new pulse -> executes IdleTick.
    now.store(1_800_008_650, Ordering::Relaxed);
    let daemon_rt = MemoryRuntime::builder()
        .identity(MemoryIdentity::new("idle-agent", "idle-owner").unwrap())
        .scope(MemoryScope::new("daemon", "idle-contract").unwrap())
        .store(store.clone())
        .clock(Arc::new(MutableClock(Arc::clone(&now))))
        .capability_policy(MemoryCapabilityPolicy::strict_profile())
        .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
        .build()
        .unwrap();
    daemon_rt
        .finalize_turn(MemoryTurnFinalizeRequest {
            turn: CanonicalTurnDelta {
                turn_id: "sys-idle-wake-1".into(),
                conversation: ConversationScope {
                    channel: "daemon".into(),
                    chat_id: "idle-contract".into(),
                    conversation_id: Some("idle-contract".into()),
                },
                subject: runtime.subject_id().into(),
                delivery_status: MemoryTurnDeliveryStatus::Delivered,
                source: MemoryTurnSource {
                    ingress: IngressKind::System,
                    channel: "daemon".into(),
                    provider: None,
                    protocol: MemoryTurnProtocol::Native,
                    endpoint: None,
                    model_alias: None,
                    model_resolved: None,
                    request_id: None,
                    client_conversation_hint: None,
                },
                actor: None,
                input_messages: vec![TranscriptInputMessage::new(
                    "system",
                    "background daemon restarted crashed worker",
                    MemoryEvidenceAuthority::RuntimeObservation,
                )],
                assistant_messages: vec![TranscriptAssistantMessage::complete(
                    TranscriptInputMessage::assistant("ok"),
                )],
                tool_observations: Vec::new(),
                external_content_used: false,
                candidate_ids: Vec::new(),
            },
            learning: PostTurnLearningInputV3::empty(),
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
        })
        .unwrap();

    let mut private = MemoryPrivacyPolicy::standard_private_boundary();
    private.governance_model_disclosure_allowed = false;
    let private_runtime = MemoryRuntime::builder()
        .identity(MemoryIdentity::new("idle-agent", "idle-owner").unwrap())
        .scope(MemoryScope::new("local", "idle-contract").unwrap())
        .store(store)
        .clock(Arc::new(MutableClock(Arc::clone(&now))))
        .capability_policy(MemoryCapabilityPolicy::strict_profile())
        .privacy_policy(private)
        .build()
        .unwrap();
    let denied = private_runtime
        .run_idle_self_runtime_tick(
            &mut support::StaticHttpClient,
            &PanicLlmClient,
            MemoryIdleSelfRuntimeRequest::default(),
        )
        .unwrap();
    assert_eq!(denied.reason, "governance_model_disclosure_denied");
    assert!(!denied.soul_mutated && !denied.non_soul_mutated);

    if withdraw_before_http {
        struct Withdraw<'a> {
            runtime: &'a MemoryRuntime,
            checked: AtomicBool,
        }
        impl LlmClient for Withdraw<'_> {
            fn model_compat(&self) -> LlmModelCompat {
                LlmModelCompat::default()
            }
            fn chat(
                &self,
                http: &mut dyn LlmHttpClient,
                _: &str,
                _: &[Message],
                _: Option<&[ToolSpec]>,
                _: ToolChoicePolicy,
            ) -> Result<LlmResponse> {
                assert!(
                    !self.checked.swap(true, Ordering::SeqCst),
                    "later model calls must not receive stale material"
                );
                self.runtime
                    .request_transcript_lifecycle(bm_sdk::MemoryTranscriptLifecycleRequest {
                        memory_space_id: self.runtime.memory_space_id().into(),
                        channel_id: "local".into(),
                        conversation_id: "idle-contract".into(),
                        turn_id: Some("seed-turn-1".into()),
                        transition: bm_sdk::TranscriptLifecycleTransition::Mask,
                        reason: "withdraw idle source".into(),
                    })
                    .unwrap();
                let plain = http.do_post("fixture", &[], b"private");
                assert!(
                    matches!(plain, Err(ref error) if error.stage()=="subject_soul_store_expected_state")
                );
                let streamed =
                    http.do_post_streaming("fixture", &[], b"private", None, &mut |_| {
                        panic!("no streaming bytes")
                    });
                assert!(
                    matches!(streamed, Err(ref error) if error.stage()=="subject_soul_store_expected_state")
                );
                Err(bm_sdk::Error::conflict(
                    "subject_soul_store_expected_state",
                    "source withdrawn",
                ))
            }
        }
        let model = Withdraw {
            runtime: &runtime,
            checked: AtomicBool::new(false),
        };
        let outcome = runtime.run_idle_self_runtime_tick(
            &mut support::StaticHttpClient,
            &model,
            MemoryIdleSelfRuntimeRequest::default(),
        );
        assert!(model.checked.load(Ordering::SeqCst));
        assert!(outcome.is_err(), "no stale idle commit");
        return;
    }

    struct RevokedBeforeCommit;
    impl bm_sdk::GovernanceCommitAuthority for RevokedBeforeCommit {
        fn commit(&self, _: &mut dyn FnMut() -> bm_sdk::Result<()>) -> bm_sdk::Result<()> {
            Err(bm_sdk::Error::conflict(
                "fixture_provider_revoked",
                "revoked",
            ))
        }
    }
    let revoked = runtime.run_idle_self_runtime_tick_with_authority(
        &mut support::StaticHttpClient,
        &scripted,
        MemoryIdleSelfRuntimeRequest::default(),
        Some(&RevokedBeforeCommit),
    );
    assert!(matches!(revoked, Err(error) if error.stage() == "fixture_provider_revoked"));
    assert!(saw_idle_world_update.swap(false, Ordering::SeqCst));
    assert_eq!(
        runtime
            .read_autonomy_cadence()
            .unwrap()
            .last_autonomy_run_at,
        Some(1_800_007_600)
    );

    let executed = runtime
        .run_idle_self_runtime_tick(
            &mut support::StaticHttpClient,
            &scripted,
            MemoryIdleSelfRuntimeRequest::default(),
        )
        .unwrap();
    assert_eq!(executed.disposition, AutonomyIdleDisposition::Executed);
    assert!(executed.soul_mutated);
    assert!(executed.world_sense_updated);
    assert!(saw_idle_world_update.load(Ordering::SeqCst));
    let after = runtime.read_autonomy_cadence().unwrap();
    assert_eq!(after.last_autonomy_run_at, Some(1_800_008_650));
    assert_eq!(after.next_eligible_idle_at, Some(1_800_009_550));
    assert_eq!(
        after.last_cycle_disposition,
        Some(AutonomyIdleDisposition::Executed)
    );
}

#[test]
fn system_outreach_finalize_and_governance_preserve_last_user_turn_at() {
    use std::sync::atomic::{AtomicU64, Ordering};

    use bm_core::llm::{
        LlmClient, LlmHttpClient, LlmModelCompat, LlmResponse, Message, StopReason,
        ToolChoicePolicy, ToolSpec,
    };
    use bm_sdk::{
        primary_human_subject_id, AuthorizedGovernanceEnvelope, CanonicalTurnDelta,
        ConversationScope, GovernanceEgressAuthority, GovernanceExecutionOperation,
        GovernanceExecutionPort, GovernanceExecutionPortFailure,
        ImmutableGovernanceExecutionBinding, IngressKind, MemoryBriefProjectionRequest,
        MemoryClock, MemoryGovernanceBindingInstallRequest, MemoryLearningCycleRequest,
        MemoryLearningEngine, MemoryTurnDeliveryStatus, MemoryTurnFinalizeRequest,
        MemoryTurnProtocol, MemoryTurnSource, PostTurnGovernanceProviderProtocolV1,
        PostTurnLearningInputV3, SubjectSoulFoundingCharterSeedV1, SubjectSoulProvisionIntentV1,
        TranscriptAssistantMessage, TranscriptInputMessage,
    };

    struct MutableClock(Arc<AtomicU64>);
    impl MemoryClock for MutableClock {
        fn now_secs(&self) -> u64 {
            self.0.load(Ordering::Relaxed)
        }
    }

    struct QuietLlm;
    impl LlmClient for QuietLlm {
        fn model_compat(&self) -> LlmModelCompat {
            LlmModelCompat::default()
        }
        fn chat(
            &self,
            _: &mut dyn LlmHttpClient,
            system: &str,
            _: &[Message],
            _: Option<&[ToolSpec]>,
            _: ToolChoicePolicy,
        ) -> Result<LlmResponse> {
            let content = if system.contains("persona interpretation") {
                r#"{"decision":"no_change"}"#
            } else if system.contains("private garden") {
                "null"
            } else if system.contains("inward autonomy runtime") {
                "{}"
            } else {
                "[]"
            };
            Ok(LlmResponse {
                content: content.to_string(),
                stop_reason: StopReason::EndTurn,
                tool_calls: None,
            })
        }
    }

    struct Port<'a>(&'a QuietLlm);
    impl GovernanceExecutionPort for Port<'_> {
        fn execute(
            &mut self,
            _: &AuthorizedGovernanceEnvelope,
            _: &ImmutableGovernanceExecutionBinding,
            egress: &GovernanceEgressAuthority,
            operation: &mut dyn GovernanceExecutionOperation,
        ) -> std::result::Result<(), GovernanceExecutionPortFailure> {
            egress
                .revalidate_before_egress()
                .map_err(GovernanceExecutionPortFailure::Other)?;
            operation
                .run(&mut support::StaticHttpClient, self.0)
                .map_err(GovernanceExecutionPortFailure::Other)
        }
    }

    let now = Arc::new(AtomicU64::new(1_800_000_000));
    let store = support::open_memory_store(
        StoreBackendConfig::in_memory(support::host_test_profile()).unwrap(),
    )
    .unwrap();
    let mut cap = MemoryCapabilityPolicy::strict_profile();
    cap.maintenance_enabled = true;
    let runtime = Arc::new(
        MemoryRuntime::builder()
            .identity(MemoryIdentity::new("outreach-agent", "outreach-owner").unwrap())
            .scope(MemoryScope::new("local", "outreach-chat").unwrap())
            .store(store)
            .clock(Arc::new(MutableClock(Arc::clone(&now))))
            .capability_policy(cap)
            .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
            .build()
            .unwrap(),
    );
    runtime
        .provision_subject_soul(SubjectSoulProvisionIntentV1::Founding {
            operation_id: "outreach-founding-1".to_string(),
            human_actor_subject_id: primary_human_subject_id("outreach-owner"),
            charter: Box::new(
                SubjectSoulFoundingCharterSeedV1 {
                    identity_anchor: Some("steady assistant".to_string()),
                    character_tendencies: vec!["direct".to_string()],
                    priority_constitution: vec!["truthfulness".to_string()],
                    non_negotiables: vec!["protect private material".to_string()],
                    default_response_mode: Some("direct".to_string()),
                    default_initiative_posture: None,
                    default_relationship_posture: None,
                    boundary_doctrine: None,
                    truth_seeking_commitment: None,
                    self_preservation_doctrine: None,
                    repair_doctrine: None,
                    change_principle: None,
                }
                .canonicalize()
                .unwrap(),
            ),
            source_asserted_at: Some(1_799_999_900),
        })
        .unwrap();
    runtime
        .install_governance_binding(MemoryGovernanceBindingInstallRequest {
            source_owner_id: "outreach-host".into(),
            source_config_id: "single-provider".into(),
            source_revision: 1,
            protocol: PostTurnGovernanceProviderProtocolV1::OllamaNative,
            endpoint: "http://127.0.0.1:11434/api".into(),
            model_id: "synthetic".into(),
            credential_reference: None,
            request_timeout_ms: 30_000,
            max_input_tokens: 8192,
            max_output_tokens: 2048,
            provider_permission_generation: 1,
        })
        .unwrap();

    let proj1 = runtime
        .project(MemoryProjectionRequest {
            binding: ProceduralProjectionBindingV1::Turn {
                turn_id: "user-turn-1".into(),
            },
            temporal_operation: MemoryRecallTemporalOperation::Current,
            user_query: "Please remember my quiet-hours rule.".into(),
            system_max_len: 4096,
            recent_messages_limit: 8,
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
            structured_query_facets: Vec::new(),
            tool_registry_refs: Vec::new(),
        })
        .unwrap();
    let mut learning1 = PostTurnLearningInputV3::empty();
    learning1.selection_receipt = Some(proj1.report().selection_receipt().unwrap().clone());
    runtime
        .finalize_turn(MemoryTurnFinalizeRequest {
            turn: CanonicalTurnDelta {
                turn_id: "user-turn-1".into(),
                conversation: ConversationScope {
                    channel: "local".into(),
                    chat_id: "outreach-chat".into(),
                    conversation_id: Some("outreach-chat".into()),
                },
                subject: runtime.subject_id().into(),
                delivery_status: MemoryTurnDeliveryStatus::Delivered,
                source: MemoryTurnSource {
                    ingress: IngressKind::User,
                    channel: "local".into(),
                    provider: None,
                    protocol: MemoryTurnProtocol::Native,
                    endpoint: None,
                    model_alias: None,
                    model_resolved: None,
                    request_id: None,
                    client_conversation_hint: None,
                },
                actor: None,
                input_messages: vec![TranscriptInputMessage::user(
                    "Please remember my quiet-hours rule before tonight.",
                )],
                assistant_messages: vec![TranscriptAssistantMessage::complete(
                    TranscriptInputMessage::assistant("Understood, I will keep quiet hours."),
                )],
                tool_observations: Vec::new(),
                external_content_used: false,
                candidate_ids: Vec::new(),
            },
            learning: learning1,
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
        })
        .unwrap();
    let llm = QuietLlm;
    let mut port = Port(&llm);
    let _ = MemoryLearningEngine::attach(Arc::clone(&runtime))
        .unwrap()
        .run_due_cycle(
            MemoryLearningCycleRequest {
                lease_owner: "worker-1".into(),
                lease_duration_secs: 60,
            },
            &mut port,
        )
        .unwrap();
    assert_eq!(
        runtime.read_autonomy_cadence().unwrap().last_user_turn_at,
        Some(1_800_000_000)
    );

    now.store(1_800_007_200, Ordering::Relaxed);
    let proj2 = runtime
        .project(MemoryProjectionRequest {
            binding: ProceduralProjectionBindingV1::Turn {
                turn_id: "system-outreach-1".into(),
            },
            temporal_operation: MemoryRecallTemporalOperation::Current,
            user_query: "proactive disk cleanup notification".into(),
            system_max_len: 4096,
            recent_messages_limit: 8,
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
            structured_query_facets: Vec::new(),
            tool_registry_refs: Vec::new(),
        })
        .unwrap();
    let mut learning2 = PostTurnLearningInputV3::empty();
    learning2.selection_receipt = Some(proj2.report().selection_receipt().unwrap().clone());
    let outreach_rep = runtime
        .finalize_turn(MemoryTurnFinalizeRequest {
            turn: CanonicalTurnDelta {
                turn_id: "system-outreach-1".into(),
                conversation: ConversationScope {
                    channel: "local".into(),
                    chat_id: "outreach-chat".into(),
                    conversation_id: Some("outreach-chat".into()),
                },
                subject: runtime.subject_id().into(),
                delivery_status: MemoryTurnDeliveryStatus::Delivered,
                source: MemoryTurnSource {
                    ingress: IngressKind::System,
                    channel: "system_outreach".into(),
                    provider: None,
                    protocol: MemoryTurnProtocol::Native,
                    endpoint: None,
                    model_alias: None,
                    model_resolved: None,
                    request_id: None,
                    client_conversation_hint: None,
                },
                actor: None,
                input_messages: Vec::new(),
                assistant_messages: vec![TranscriptAssistantMessage::complete(
                    TranscriptInputMessage::assistant(
                        "Disk usage reached 90 percent; cleaned old build cache.",
                    ),
                )],
                tool_observations: Vec::new(),
                external_content_used: false,
                candidate_ids: Vec::new(),
            },
            learning: learning2,
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
        })
        .unwrap();
    assert!(outreach_rep
        .transcript_commit
        .as_ref()
        .is_some_and(|report| report.committed));
    let _ = MemoryLearningEngine::attach(Arc::clone(&runtime))
        .unwrap()
        .run_due_cycle(
            MemoryLearningCycleRequest {
                lease_owner: "worker-2".into(),
                lease_duration_secs: 60,
            },
            &mut port,
        )
        .unwrap();

    let brief = runtime
        .project_brief(MemoryBriefProjectionRequest {
            binding: ProceduralProjectionBindingV1::Preview,
            temporal_operation: MemoryRecallTemporalOperation::Current,
            user_query: "disk cache status".into(),
            system_max_len: 2048,
            max_episodic_pulses: 4,
            max_factual_items: 2,
            include_procedural_hints: false,
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
            structured_query_facets: Vec::new(),
            tool_registry_refs: Vec::new(),
        })
        .unwrap();
    assert!(brief
        .provider_payload()
        .system_memory_block()
        .contains("Disk usage reached 90 percent"));
    assert_eq!(
        runtime.read_autonomy_cadence().unwrap().last_user_turn_at,
        Some(1_800_000_000),
        "IngressKind::System outreach turn must not advance last_user_turn_at"
    );
}
