use super::*;
#[path = "future.rs"]
pub(super) mod future;

#[test]
fn run_idle_self_runtime_tick_enforces_short_circuits_and_executes_with_new_material() {
    exercise_idle_tick(false);
}

#[test]
fn idle_rechecks_soul_withdrawal_between_model_call_and_http() {
    exercise_idle_tick(true);
}

#[test]
fn idle_receipt_tracks_shorter_committed_interval() {
    run_idle_scenario(false, None, Some(600));
}

#[test]
fn idle_receipt_stops_when_committed_strategy_disables_idle() {
    run_idle_scenario(false, None, None);
}

fn exercise_idle_tick(withdraw_before_http: bool) {
    run_idle_scenario(withdraw_before_http, None, Some(900));
}

fn strategy_response(focus: &str, interval: Option<u64>) -> String {
    serde_json::json!({
        "current_mode": "steady",
        "active_priorities": "quiet reflection",
        "write_policy": "compact",
        "next_focus": focus,
        "cadence_reason": "periodic check",
        "self_model_tendency": "retain",
        "private_docs_tendency": "retain",
        "private_garden_tendency": "retain",
        "idle_enabled": interval.is_some(),
        "idle_interval_secs": interval.unwrap_or(900)
    })
    .to_string()
}

fn run_idle_scenario(
    withdraw_before_http: bool,
    seed: Option<future::Seed<'_>>,
    next_interval: Option<u64>,
) {
    use std::sync::atomic::AtomicBool;

    use bm_core::llm::{
        LlmClient, LlmHttpClient, LlmModelCompat, LlmResponse, Message, StopReason,
        ToolChoicePolicy, ToolSpec,
    };
    use bm_core::memory::MemoryEvidenceAuthority;
    use bm_sdk::{
        primary_human_subject_id, AuthorizedGovernanceEnvelope, AutonomyIdleDisposition,
        CanonicalTurnDelta, ConversationScope, GovernanceEgressAuthority,
        GovernanceExecutionOperation, GovernanceExecutionPort, GovernanceExecutionPortFailure,
        ImmutableGovernanceExecutionBinding, IngressKind, MemoryGovernanceBindingInstallRequest,
        MemoryIdleSelfRuntimeRequest, MemoryLearningEngine, MemoryTurnDeliveryStatus,
        MemoryTurnFinalizeRequest, MemoryTurnProtocol, MemoryTurnSource,
        PostTurnGovernanceProviderProtocolV1, PostTurnLearningInputV3,
        SubjectSoulFoundingCharterSeedV1, SubjectSoulProvisionIntentV1, TranscriptAssistantMessage,
        TranscriptInputMessage,
    };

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
        interval: Option<u64>,
        focus: String,
        sent_strategy: AtomicBool,
        post_reply: Option<future::PostReply>,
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
            let strategy;
            let response;
            let content = if system.contains("persona interpretation") {
                r#"{"decision":"no_change"}"#
            } else if system.contains("private garden") {
                "null"
            } else if system.contains("private autonomy strategy") {
                strategy = strategy_response(&self.focus, self.interval);
                self.sent_strategy.store(true, Ordering::SeqCst);
                &strategy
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
                if let Some(model) = &self.post_reply {
                    response = model.respond(&messages[0].content);
                    &response
                } else {
                    "{}"
                }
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
    let store = if let Some(context) = seed {
        context.fixture.store()
    } else {
        support::open_memory_store(
            StoreBackendConfig::in_memory(support::host_test_profile()).unwrap(),
        )
        .unwrap()
    };
    let mut cap = MemoryCapabilityPolicy::strict_profile();
    cap.maintenance_enabled = true;
    let mut builder = MemoryRuntime::builder();
    if let Some(context) = seed {
        let current = store
            .subject_authority_root(&bm_sdk::default_memory_space_id("idle-owner"))
            .unwrap();
        builder = builder
            .subject_registry(
                current
                    .map(|root| root.registry)
                    .unwrap_or_else(future::registry),
            )
            .subject_id(context.subject);
    }
    let prefix = seed.map_or("seed", |context| context.subject);
    let runtime = Arc::new(
        builder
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
            operation_id: format!("{prefix}-idle-founding-1"),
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

    let (query, reply) = if seed.is_some() {
        (
            "The afternoon light looks lovely today.",
            "It feels like a quiet afternoon.",
        )
    } else {
        (
            "Start monitoring host health and summarize our priorities clearly.",
            "I will watch host health and keep priorities concise.",
        )
    };
    let user_turn = |id: &str| {
        let proj = runtime
            .project(MemoryProjectionRequest {
                binding: ProceduralProjectionBindingV1::Turn { turn_id: id.into() },
                temporal_operation: MemoryRecallTemporalOperation::Current,
                user_query: query.into(),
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
                    turn_id: id.into(),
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
                    input_messages: vec![TranscriptInputMessage::user(query)],
                    assistant_messages: vec![TranscriptAssistantMessage::complete(
                        TranscriptInputMessage::assistant(reply),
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
    };
    user_turn(&format!("{prefix}-turn-1"));
    let saw_idle_world_update = Arc::new(AtomicBool::new(false));
    let mut scripted = ScriptedGovernanceLlm {
        interval: Some(900),
        focus: seed
            .map(|_| "private thought")
            .unwrap_or("environment")
            .into(),
        sent_strategy: AtomicBool::new(false),
        post_reply: seed
            .map(|context| future::PostReply::new(context.revision, now.clone(), context.delay)),
        saw_idle_world_update: Arc::clone(&saw_idle_world_update),
    };
    let settle = |model: &ScriptedGovernanceLlm| {
        let mut port = Port(model);
        let cycle = MemoryLearningEngine::attach(Arc::clone(&runtime))
            .unwrap()
            .run_due_cycle(
                bm_sdk::MemoryLearningCycleRequest {
                    lease_owner: "seed-worker".into(),
                    lease_duration_secs: 60,
                },
                &mut port,
            )
            .unwrap();
        if let bm_sdk::MemoryLearningCycleOutcome::Failed(ref state) = *cycle.outcome {
            panic!("signed turn failed: {}", state.reason);
        }
        assert!(
            matches!(
                *cycle.outcome,
                bm_sdk::MemoryLearningCycleOutcome::Completed(_)
            ),
            "expected a completed signed turn, got {:?}",
            std::mem::discriminant(&*cycle.outcome)
        );
    };
    settle(&scripted);
    assert!(scripted.sent_strategy.swap(false, Ordering::SeqCst));
    let seeded_cadence = runtime.read_autonomy_cadence().unwrap();
    assert_eq!(
        seeded_cadence.availability,
        AutonomyCadenceAvailability::Ready
    );
    assert!(seeded_cadence.idle_enabled);
    assert_eq!(seeded_cadence.idle_interval_secs, Some(900));
    assert_eq!(seeded_cadence.last_autonomy_run_at, Some(1_800_000_000));
    assert_eq!(seeded_cadence.next_eligible_idle_at, Some(1_800_000_900));

    if seed.is_some() {
        now.store(future::REVISION, Ordering::SeqCst);
        user_turn(&format!("{prefix}-turn-2"));
        settle(&scripted);
        scripted.post_reply.as_ref().unwrap().assert_revision();
        scripted.sent_strategy.store(false, Ordering::SeqCst);
        scripted.focus = future::UNRELATED.into();
        // Refresh an unrelated strategy in a separate, user-free maintenance cycle.
        now.store(future::REVISION + 36_000, Ordering::SeqCst);
        let refreshed = runtime
            .run_idle_self_runtime_tick(
                &mut support::StaticHttpClient,
                &scripted,
                MemoryIdleSelfRuntimeRequest::default(),
            )
            .unwrap();
        assert_eq!(refreshed.disposition, AutonomyIdleDisposition::Executed);
        assert!(scripted.sent_strategy.load(Ordering::SeqCst));
        return;
    }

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
    // The standard strategy refresh window is four hours. Keep the unchanged
    // control inside that window and exercise both changes after it.
    let wake_at = if next_interval == Some(900) {
        1_800_008_650
    } else {
        1_800_014_650
    };
    now.store(wake_at, Ordering::Relaxed);
    let daemon_rt = MemoryRuntime::builder()
        .identity(MemoryIdentity::new("idle-agent", "idle-owner").unwrap())
        .scope(MemoryScope::new("daemon", "idle-contract").unwrap())
        .store(store.clone())
        .clock(Arc::new(MutableClock(Arc::clone(&now))))
        .capability_policy(MemoryCapabilityPolicy::strict_profile())
        .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
        .build()
        .unwrap();
    let system_event = |id: &str| {
        daemon_rt
            .finalize_turn(MemoryTurnFinalizeRequest {
                turn: CanonicalTurnDelta {
                    turn_id: id.into(),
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
    };
    system_event("sys-idle-wake-1");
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
    scripted.interval = next_interval;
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

    assert_eq!(
        runtime.read_autonomy_cadence().unwrap().idle_interval_secs,
        Some(900)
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
    assert_eq!(after.last_autonomy_run_at, Some(wake_at));
    assert_eq!(after.idle_interval_secs, next_interval);
    assert_eq!(
        after.next_eligible_idle_at,
        next_interval.map(|s| wake_at + s)
    );
    assert_eq!(executed.next_eligible_idle_at, after.next_eligible_idle_at);
    let other = daemon_rt.read_autonomy_cadence().unwrap();
    assert_eq!(other.next_eligible_idle_at, after.next_eligible_idle_at);
    assert_eq!(other.last_cycle_disposition, None);
    let retry = runtime
        .run_idle_self_runtime_tick(
            &mut support::StaticHttpClient,
            &PanicLlmClient,
            MemoryIdleSelfRuntimeRequest::default(),
        )
        .unwrap();
    assert_eq!(retry.next_eligible_idle_at, after.next_eligible_idle_at);
    assert_eq!(
        retry.disposition,
        if next_interval.is_some() {
            AutonomyIdleDisposition::SkippedCooldown
        } else {
            AutonomyIdleDisposition::SkippedDisabled
        }
    );
    assert_eq!(
        after.last_cycle_disposition,
        Some(AutonomyIdleDisposition::Executed)
    );
    let latest = runtime.read_autonomy_cadence().unwrap();
    assert_eq!(latest.last_cycle_disposition, Some(retry.disposition));
    assert_eq!(latest.last_autonomy_run_at, after.last_autonomy_run_at);

    if next_interval == Some(900) {
        // Arrival after settlement, but in the same second and on the same channel.
        system_event("sys-idle-wake-2");
        now.store(wake_at + 900, Ordering::Relaxed);
        let second = runtime
            .run_idle_self_runtime_tick(
                &mut support::StaticHttpClient,
                &scripted,
                MemoryIdleSelfRuntimeRequest::default(),
            )
            .unwrap();
        assert_eq!(second.disposition, AutonomyIdleDisposition::Executed);
        assert!(second.world_sense_updated);
        now.store(wake_at + 901, Ordering::Relaxed);
        user_turn("early-after-idle");
        settle(&scripted);
        assert_eq!(
            runtime
                .read_autonomy_cadence()
                .unwrap()
                .last_autonomy_run_at,
            Some(wake_at + 900)
        );
        now.store(wake_at + 1801, Ordering::Relaxed);
        user_turn("after-idle");
        settle(&scripted);
        let sampled = runtime.read_autonomy_cadence().unwrap();
        assert_eq!(
            sampled.last_cycle_disposition,
            Some(AutonomyIdleDisposition::Executed)
        );
        assert_eq!(sampled.last_autonomy_run_at, Some(wake_at + 1801));
    }
}

use std::sync::atomic::{AtomicU64, Ordering};

pub(super) struct MutableClock(pub(super) Arc<AtomicU64>);
impl bm_sdk::MemoryClock for MutableClock {
    fn now_secs(&self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }
}
