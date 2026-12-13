mod support;

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;

use bm_sdk::{
    AuthorizedGovernanceEnvelope, CanonicalTurnDelta, ConversationScope, CooperativeYieldReason,
    GovernanceEgressAuthority, GovernanceExecutionOperation, GovernanceExecutionPort,
    GovernanceExecutionPortFailure, ImmutableGovernanceExecutionBinding, IngressKind, LlmClient,
    LlmHttpClient, LlmResponse, MemoryCapabilityPolicy, MemoryClock,
    MemoryGovernanceBindingInstallRequest, MemoryIdentity, MemoryLearningCycleOutcome,
    MemoryLearningCycleRequest, MemoryLearningEngine, MemoryPrivacyPolicy, MemoryRuntime,
    MemoryScope, MemoryTurnDeliveryStatus, MemoryTurnFinalizeRequest, MemoryTurnProtocol,
    MemoryTurnSource, Message, NoopMemoryAuditSink, PostTurnGovernanceJobStatusV2,
    PostTurnGovernanceProviderProtocolV1, PostTurnLearningInputV3, PressureLevel,
    RuntimeLifecycleModeInput, StopReason, StoreBackendConfig, ToolChoicePolicy, ToolSpec,
    TranscriptAssistantMessage, TranscriptInputMessage,
};

struct AdvancingClock(AtomicU64);
impl MemoryClock for AdvancingClock {
    fn now_secs(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}

struct MinimalGovLlm {
    calls: AtomicUsize,
}
impl LlmClient for MinimalGovLlm {
    fn chat(
        &self,
        _http: &mut dyn LlmHttpClient,
        system: &str,
        _messages: &[Message],
        _tools: Option<&[ToolSpec]>,
        _tool_choice: ToolChoicePolicy,
    ) -> bm_sdk::Result<LlmResponse> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let content = if system.contains("consolidated post-turn pulse runtime") {
            r#"{"long_term":[{"topic":"rig","content":"staging rig 77 is online"}]}"#.to_owned()
        } else if system.contains("persona interpretation") {
            r#"{"decision":"no_change"}"#.to_owned()
        } else if system.contains("private garden") {
            "null".to_owned()
        } else if system.contains("inward autonomy runtime") {
            "{}".to_owned()
        } else {
            "[]".to_owned()
        };
        Ok(LlmResponse {
            content,
            stop_reason: StopReason::EndTurn,
            tool_calls: None,
        })
    }
}

struct YieldOnceThenRunPort<'a> {
    yielded_once: bool,
    http: &'a mut support::StaticHttpClient,
    llm: &'a MinimalGovLlm,
}
impl GovernanceExecutionPort for YieldOnceThenRunPort<'_> {
    fn execute(
        &mut self,
        _envelope: &AuthorizedGovernanceEnvelope,
        _binding: &ImmutableGovernanceExecutionBinding,
        egress: &GovernanceEgressAuthority,
        operation: &mut dyn GovernanceExecutionOperation,
    ) -> std::result::Result<(), GovernanceExecutionPortFailure> {
        if !self.yielded_once {
            self.yielded_once = true;
            return Err(GovernanceExecutionPortFailure::Yielded {
                reason: CooperativeYieldReason::ForegroundTurnActive,
                retry_after_secs: 20,
            });
        }
        egress.revalidate_before_egress()?;
        operation.run(self.http, self.llm)?;
        Ok(())
    }
}

fn binding_req() -> MemoryGovernanceBindingInstallRequest {
    MemoryGovernanceBindingInstallRequest {
        source_owner_id: "host-owner".to_owned(),
        source_config_id: "gov-provider".to_owned(),
        source_revision: 1,
        protocol: PostTurnGovernanceProviderProtocolV1::OpenAiCompatible,
        endpoint: "http://127.0.0.1:8080/v1".to_owned(),
        model_id: "gov-small".to_owned(),
        credential_reference: None,
        request_timeout_ms: 15_000,
        max_input_tokens: 2048,
        max_output_tokens: 512,
        provider_permission_generation: 1,
    }
}

fn turn_req(
    turn_id: &str,
    channel: &str,
    chat_id: &str,
    subject: &str,
) -> MemoryTurnFinalizeRequest {
    MemoryTurnFinalizeRequest {
        turn: CanonicalTurnDelta {
            turn_id: turn_id.to_owned(),
            conversation: ConversationScope {
                channel: channel.to_owned(),
                chat_id: chat_id.to_owned(),
                conversation_id: Some(chat_id.to_owned()),
            },
            subject: subject.to_owned(),
            delivery_status: MemoryTurnDeliveryStatus::Delivered,
            source: MemoryTurnSource {
                ingress: IngressKind::User,
                channel: channel.to_owned(),
                provider: None,
                protocol: MemoryTurnProtocol::Native,
                endpoint: None,
                model_alias: None,
                model_resolved: None,
                request_id: None,
                client_conversation_hint: None,
            },
            actor: None,
            input_messages: vec![TranscriptInputMessage::user("Remember staging rig 77")],
            assistant_messages: vec![TranscriptAssistantMessage::complete(
                TranscriptInputMessage::assistant("Noted staging rig 77."),
            )],
            tool_observations: Vec::new(),
            external_content_used: false,
            candidate_ids: vec!["cand-1".to_owned()],
        },
        learning: PostTurnLearningInputV3::empty(),
        pressure: PressureLevel::Normal,
        mode_input: RuntimeLifecycleModeInput::default(),
    }
}

#[test]
fn cooperative_yield_consumes_zero_attempts_and_subject_wide_engine_runs_cross_channel_jobs() {
    let clock = Arc::new(AdvancingClock(AtomicU64::new(1_800_000_500)));
    let store = support::open_memory_store(
        StoreBackendConfig::in_memory(support::host_test_profile()).unwrap(),
    )
    .unwrap();

    let rt_cli = Arc::new(
        MemoryRuntime::builder()
            .identity(MemoryIdentity::new("agent-main", "owner-1").unwrap())
            .scope(MemoryScope::new("cli", "chat-cli").unwrap())
            .store(store.clone())
            .clock(clock.clone())
            .capability_policy(MemoryCapabilityPolicy::strict_profile())
            .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
            .audit_sink(Arc::new(NoopMemoryAuditSink))
            .build()
            .unwrap(),
    );
    rt_cli.install_governance_binding(binding_req()).unwrap();

    let rt_web = Arc::new(
        MemoryRuntime::builder()
            .identity(MemoryIdentity::new("agent-main", "owner-1").unwrap())
            .scope(MemoryScope::new("web", "chat-web").unwrap())
            .store(store)
            .clock(clock.clone())
            .capability_policy(MemoryCapabilityPolicy::strict_profile())
            .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
            .audit_sink(Arc::new(NoopMemoryAuditSink))
            .build()
            .unwrap(),
    );
    rt_web.install_governance_binding(binding_req()).unwrap();
    rt_web
        .finalize_turn(turn_req("web-t1", "web", "chat-web", rt_web.subject_id()))
        .unwrap();

    // Scoped `attach` on `rt_cli` stays isolated from `rt_web`:
    let scoped_engine = MemoryLearningEngine::attach(Arc::clone(&rt_cli)).unwrap();
    let mut http = support::StaticHttpClient;
    let llm = MinimalGovLlm {
        calls: AtomicUsize::new(0),
    };
    let mut port = YieldOnceThenRunPort {
        yielded_once: false,
        http: &mut http,
        llm: &llm,
    };
    let scoped_out = *scoped_engine
        .run_due_cycle(
            MemoryLearningCycleRequest {
                lease_owner: "worker-1".to_owned(),
                lease_duration_secs: 60,
            },
            &mut port,
        )
        .unwrap()
        .outcome;
    assert!(matches!(
        scoped_out,
        MemoryLearningCycleOutcome::Idle { .. }
    ));

    // `attach_subject_wide` on `rt_cli` discovers `rt_web`'s due job!
    let subject_engine = MemoryLearningEngine::attach_subject_wide(Arc::clone(&rt_cli)).unwrap();
    let first = *subject_engine
        .run_due_cycle(
            MemoryLearningCycleRequest {
                lease_owner: "worker-1".to_owned(),
                lease_duration_secs: 60,
            },
            &mut port,
        )
        .unwrap()
        .outcome;
    let MemoryLearningCycleOutcome::Yielded(yield_rep) = first else {
        panic!("expected Yielded outcome, got {first:?}");
    };
    assert_eq!(
        yield_rep.reason,
        CooperativeYieldReason::ForegroundTurnActive
    );
    assert_eq!(yield_rep.retry_after_secs, 20);
    assert!(yield_rep.checkpoint_preserved);
    assert_eq!(yield_rep.job.status, PostTurnGovernanceJobStatusV2::Pending);
    assert_eq!(
        yield_rep.job.attempt_count, 0,
        "CooperativeYield MUST consume zero retry attempts"
    );
    assert!(yield_rep.job.last_error_class.is_none());
    assert!(yield_rep.job.last_failure_stage.is_none());
    assert!(yield_rep.job.last_failure_code.is_none());

    // Before `retry_after_secs` elapses, cycle is Idle:
    clock.0.store(1_800_000_510, Ordering::SeqCst);
    let too_early = *subject_engine
        .run_due_cycle(
            MemoryLearningCycleRequest {
                lease_owner: "worker-1".to_owned(),
                lease_duration_secs: 60,
            },
            &mut port,
        )
        .unwrap()
        .outcome;
    assert!(matches!(too_early, MemoryLearningCycleOutcome::Idle { .. }));

    // Once `retry_after_secs` elapses, job claims cleanly (`attempt_count == 1`) and succeeds!
    clock.0.store(1_800_000_525, Ordering::SeqCst);
    let second = *subject_engine
        .run_due_cycle(
            MemoryLearningCycleRequest {
                lease_owner: "worker-1".to_owned(),
                lease_duration_secs: 60,
            },
            &mut port,
        )
        .unwrap()
        .outcome;
    let MemoryLearningCycleOutcome::Completed(done) = second else {
        panic!("expected Completed after yield window, got {second:?}");
    };
    assert_eq!(done.job.status, PostTurnGovernanceJobStatusV2::Succeeded);
    assert_eq!(done.job.attempt_count, 1);
}

#[cfg(not(feature = "target-esp"))]
#[test]
fn subject_discovery_keeps_job_order_across_bounded_scope_pages() {
    use bm_sdk::{
        default_agent_subject_id, MemoryLearningWake, PostTurnGovernanceIdentityV2,
        SubjectDescriptor, SubjectRegistry,
    };

    let clock = Arc::new(AdvancingClock(AtomicU64::new(1_800_000_400)));
    let store = support::open_memory_store(
        StoreBackendConfig::in_memory(support::host_test_profile()).unwrap(),
    )
    .unwrap();
    let mut subjects = SubjectRegistry::single_agent_default("owner-paged", "agent-paged").unwrap();
    subjects
        .upsert_subject(SubjectDescriptor::agent_persona(
            default_agent_subject_id("outside-paged"),
            "Independent worker",
        ))
        .unwrap();
    store.initialize_subject_registry(subjects).unwrap();
    let mount = |agent, channel, chat: &str| {
        let runtime = Arc::new(
            MemoryRuntime::builder()
                .identity(MemoryIdentity::new(agent, "owner-paged").unwrap())
                .scope(MemoryScope::new(channel, chat).unwrap())
                .store(store.clone())
                .clock(clock.clone())
                .build()
                .unwrap(),
        );
        runtime.install_governance_binding(binding_req()).unwrap();
        runtime
    };
    let mut mounts = (0..9)
        .map(|index| {
            let chat = format!("chat-{index}");
            let runtime = mount("agent-paged", "web", &chat);
            let identity = PostTurnGovernanceIdentityV2::new(
                runtime.memory_space_id(),
                runtime.subject_id(),
                "web",
                &chat,
                &chat,
                "turn",
            )
            .unwrap();
            (identity.scope_id(), chat, runtime)
        })
        .collect::<Vec<_>>();
    mounts.sort_unstable_by(|left, right| left.0.cmp(&right.0));
    let outsider = mount("outside-paged", "web", "outside");
    assert_eq!(outsider.memory_space_id(), mounts[0].2.memory_space_id());
    assert_ne!(outsider.subject_id(), mounts[0].2.subject_id());
    outsider
        .finalize_turn(turn_req("turn", "web", "outside", outsider.subject_id()))
        .unwrap();

    // The oldest in-scope job is on the second page. An even older job belongs
    // to a different mounted subject with the same space and Store.
    for (position, (_, chat, runtime)) in mounts.iter().rev().enumerate() {
        clock.0.store(
            1_800_000_500 + u64::try_from(position).unwrap(),
            Ordering::SeqCst,
        );
        runtime
            .finalize_turn(turn_req("turn", "web", chat, runtime.subject_id()))
            .unwrap();
    }
    let request = || MemoryLearningCycleRequest {
        lease_owner: "paged-worker".to_owned(),
        lease_duration_secs: 60,
    };
    let mut http = support::StaticHttpClient;
    let llm = MinimalGovLlm {
        calls: AtomicUsize::new(0),
    };
    let mut port = YieldOnceThenRunPort {
        yielded_once: false,
        http: &mut http,
        llm: &llm,
    };
    let (.., first) = &mounts[0];
    let wide = MemoryLearningEngine::attach_subject_wide(Arc::clone(first)).unwrap();
    let first_page = wide.run_due_cycle(request(), &mut port).unwrap();
    assert!(matches!(
        *first_page.outcome,
        MemoryLearningCycleOutcome::Idle { ref reason }
            if reason == "subject_governance_scan_pending"
    ));
    assert_eq!(first_page.next_wake, MemoryLearningWake::Immediately);
    assert!(!port.yielded_once);
    let second_page = wide.run_due_cycle(request(), &mut port).unwrap();
    let MemoryLearningCycleOutcome::Yielded(winner) = *second_page.outcome else {
        panic!("expected the oldest subject job after the second page");
    };
    assert_eq!(winner.job.identity.chat_id, mounts.last().unwrap().1);
    assert_eq!(winner.job.identity.mounted_subject_id, first.subject_id());

    port.yielded_once = false;
    let exact = MemoryLearningEngine::attach(Arc::clone(first)).unwrap();
    let exact_cycle = exact.run_due_cycle(request(), &mut port).unwrap();
    let MemoryLearningCycleOutcome::Yielded(winner) = *exact_cycle.outcome else {
        panic!("expected exact attachment to select its own chat immediately");
    };
    assert_eq!(winner.job.identity.chat_id, mounts[0].1);
}

#[cfg(not(feature = "target-esp"))]
#[test]
fn rolled_back_batch_does_not_fire_subject_wide_wake_before_commit() {
    use bm_sdk::{
        MemoryLearningWakeSink, MemoryTurnBatchFinalizeItem, MemoryTurnBatchFinalizeRequest,
    };

    #[derive(Default)]
    struct SubjectWakeCounter(AtomicUsize);
    impl MemoryLearningWakeSink for SubjectWakeCounter {
        fn wake(&self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    let clock = Arc::new(AdvancingClock(AtomicU64::new(1_800_001_000)));
    let store = support::open_memory_store(
        StoreBackendConfig::in_memory(support::host_test_profile()).unwrap(),
    )
    .unwrap();
    let cli_rt = Arc::new(
        MemoryRuntime::builder()
            .identity(MemoryIdentity::new("agent-batch-wake", "owner-batch-wake").unwrap())
            .scope(MemoryScope::new("cli", "chat-cli").unwrap())
            .store(store.clone())
            .clock(clock.clone())
            .build()
            .unwrap(),
    );
    let web_rt = Arc::new(
        MemoryRuntime::builder()
            .identity(MemoryIdentity::new("agent-batch-wake", "owner-batch-wake").unwrap())
            .scope(MemoryScope::new("web", "chat-web").unwrap())
            .store(store)
            .clock(clock)
            .build()
            .unwrap(),
    );

    let existing = turn_req("existing-turn", "web", "chat-web", web_rt.subject_id()).turn;
    web_rt
        .finalize_turn_batch(MemoryTurnBatchFinalizeRequest {
            items: vec![MemoryTurnBatchFinalizeItem {
                turn: existing.clone(),
                learning: PostTurnLearningInputV3::empty(),
            }],
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
        })
        .unwrap();

    let wakes = Arc::new(SubjectWakeCounter::default());
    cli_rt
        .register_subject_learning_wake_sink(wakes.clone())
        .unwrap();

    let fresh = turn_req("fresh-turn", "web", "chat-web", web_rt.subject_id()).turn;
    let mut conflicting = existing;
    conflicting.input_messages[0].content = "tampered content".to_owned();
    assert!(web_rt
        .finalize_turn_batch(MemoryTurnBatchFinalizeRequest {
            items: vec![
                MemoryTurnBatchFinalizeItem {
                    turn: fresh.clone(),
                    learning: PostTurnLearningInputV3::empty(),
                },
                MemoryTurnBatchFinalizeItem {
                    turn: conflicting,
                    learning: PostTurnLearningInputV3::empty(),
                },
            ],
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
        })
        .is_err());
    assert_eq!(
        wakes.0.load(Ordering::SeqCst),
        0,
        "uncommitted rolled-back batch must never fire subject-wide learning wake"
    );

    web_rt
        .finalize_turn_batch(MemoryTurnBatchFinalizeRequest {
            items: vec![MemoryTurnBatchFinalizeItem {
                turn: fresh,
                learning: PostTurnLearningInputV3::empty(),
            }],
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
        })
        .unwrap();
    assert!(wakes.0.load(Ordering::SeqCst) >= 1);
}

#[cfg(not(feature = "target-esp"))]
struct DirectRunPort<'a> {
    http: &'a mut support::StaticHttpClient,
    llm: &'a MinimalGovLlm,
}

#[cfg(not(feature = "target-esp"))]
impl GovernanceExecutionPort for DirectRunPort<'_> {
    fn execute(
        &mut self,
        _envelope: &AuthorizedGovernanceEnvelope,
        _binding: &ImmutableGovernanceExecutionBinding,
        egress: &GovernanceEgressAuthority,
        operation: &mut dyn GovernanceExecutionOperation,
    ) -> std::result::Result<(), GovernanceExecutionPortFailure> {
        egress.revalidate_before_egress()?;
        operation.run(self.http, self.llm)?;
        Ok(())
    }
}

#[cfg(not(feature = "target-esp"))]
#[test]
fn masked_head_of_line_turn_does_not_block_cross_channel_subject_wide_learning() {
    use bm_core::memory::TranscriptLifecycleTransition;
    use bm_sdk::MemoryTranscriptLifecycleRequest;

    let clock = Arc::new(AdvancingClock(AtomicU64::new(1_800_002_000)));
    let store = support::open_memory_store(
        StoreBackendConfig::in_memory(support::host_test_profile()).unwrap(),
    )
    .unwrap();
    let mount = |channel, chat| {
        let mut cap = MemoryCapabilityPolicy::strict_profile();
        cap.maintenance_enabled = true;
        let rt = Arc::new(
            MemoryRuntime::builder()
                .identity(MemoryIdentity::new("agent-hol", "owner-hol").unwrap())
                .scope(MemoryScope::new(channel, chat).unwrap())
                .store(store.clone())
                .clock(clock.clone())
                .capability_policy(cap)
                .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
                .audit_sink(Arc::new(NoopMemoryAuditSink))
                .build()
                .unwrap(),
        );
        rt.install_governance_binding(binding_req()).unwrap();
        rt
    };
    let cli_rt = mount("cli", "chat-cli");
    let web_rt = mount("web", "chat-web");

    cli_rt
        .finalize_turn(turn_req(
            "turn-masked",
            "cli",
            "chat-cli",
            cli_rt.subject_id(),
        ))
        .unwrap();
    clock.0.store(1_800_002_010, Ordering::SeqCst);
    web_rt
        .finalize_turn(turn_req(
            "turn-good",
            "web",
            "chat-web",
            web_rt.subject_id(),
        ))
        .unwrap();

    cli_rt
        .request_transcript_lifecycle(MemoryTranscriptLifecycleRequest {
            memory_space_id: cli_rt.memory_space_id().to_owned(),
            channel_id: "cli".to_owned(),
            conversation_id: "chat-cli".to_owned(),
            turn_id: Some("turn-masked".to_owned()),
            transition: TranscriptLifecycleTransition::Mask,
            reason: "mask_older_turn".to_owned(),
        })
        .unwrap();

    let engine = MemoryLearningEngine::attach_subject_wide(Arc::clone(&cli_rt)).unwrap();
    let mut http = support::StaticHttpClient;
    let llm = MinimalGovLlm {
        calls: AtomicUsize::new(0),
    };
    let mut port = DirectRunPort {
        http: &mut http,
        llm: &llm,
    };
    let mut completed_turn_id = None;
    for step in 0..4 {
        let cycle = engine
            .run_due_cycle(
                MemoryLearningCycleRequest {
                    lease_owner: format!("hol-worker-{step}"),
                    lease_duration_secs: 60,
                },
                &mut port,
            )
            .expect("subject-wide run_due_cycle must not abort on masked head-of-line turn");
        if let MemoryLearningCycleOutcome::Completed(done) = *cycle.outcome {
            completed_turn_id = Some(done.job.identity.turn_id);
            break;
        }
    }
    assert_eq!(completed_turn_id.as_deref(), Some("turn-good"));
}

#[cfg(not(feature = "target-esp"))]
#[test]
fn unauthorizable_disclosure_denied_job_parks_as_blocked_policy_without_stalling_subject_queue() {
    let clock = Arc::new(AdvancingClock(AtomicU64::new(1_800_003_000)));
    let store = support::open_memory_store(
        StoreBackendConfig::in_memory(support::host_test_profile()).unwrap(),
    )
    .unwrap();
    let mount = |channel: &str, chat: &str, allow_disclosure: bool| {
        let mut cap = MemoryCapabilityPolicy::strict_profile();
        cap.maintenance_enabled = true;
        let mut privacy = MemoryPrivacyPolicy::standard_private_boundary();
        privacy.governance_model_disclosure_allowed = allow_disclosure;
        let rt = Arc::new(
            MemoryRuntime::builder()
                .identity(MemoryIdentity::new("agent-policy-hol", "owner-policy-hol").unwrap())
                .scope(MemoryScope::new(channel, chat).unwrap())
                .store(store.clone())
                .clock(clock.clone())
                .capability_policy(cap)
                .privacy_policy(privacy)
                .audit_sink(Arc::new(NoopMemoryAuditSink))
                .build()
                .unwrap(),
        );
        rt.install_governance_binding(binding_req()).unwrap();
        rt
    };
    let denied_rt = mount("cli", "chat-denied", false);
    let allowed_rt = mount("web", "chat-allowed", true);

    let denied_report = denied_rt
        .finalize_turn(turn_req(
            "turn-unauthorizable",
            "cli",
            "chat-denied",
            denied_rt.subject_id(),
        ))
        .unwrap();
    let denied_job_id = denied_report.memory_consolidation.job_id.unwrap();

    clock.0.store(1_800_003_010, Ordering::SeqCst);
    allowed_rt
        .finalize_turn(turn_req(
            "turn-authorized",
            "web",
            "chat-allowed",
            allowed_rt.subject_id(),
        ))
        .unwrap();

    let engine = MemoryLearningEngine::attach_subject_wide(Arc::clone(&allowed_rt)).unwrap();
    let mut http = support::StaticHttpClient;
    let llm = MinimalGovLlm {
        calls: AtomicUsize::new(0),
    };
    let mut port = DirectRunPort {
        http: &mut http,
        llm: &llm,
    };

    let first = engine
        .run_due_cycle(
            MemoryLearningCycleRequest {
                lease_owner: "policy-hol-1".to_owned(),
                lease_duration_secs: 60,
            },
            &mut port,
        )
        .expect("unauthorizable head-of-line job must transition cleanly to BlockedPolicy");
    let MemoryLearningCycleOutcome::Blocked(blocked) = *first.outcome else {
        panic!(
            "expected BlockedPolicy outcome on cycle 1: {:?}",
            first.outcome
        );
    };
    assert_eq!(blocked.job.job_id, denied_job_id);
    assert_eq!(
        blocked.job.status,
        bm_core::memory::PostTurnGovernanceJobStatusV2::BlockedPolicy
    );
    assert!(blocked.job.execution_block_authority.is_some());
    assert_eq!(llm.calls.load(Ordering::SeqCst), 0);

    let second = engine
        .run_due_cycle(
            MemoryLearningCycleRequest {
                lease_owner: "policy-hol-2".to_owned(),
                lease_duration_secs: 60,
            },
            &mut port,
        )
        .expect("second cycle must progress past parked BlockedPolicy job");
    let MemoryLearningCycleOutcome::Completed(done) = *second.outcome else {
        panic!(
            "expected Completed outcome on cycle 2: {:?}",
            second.outcome
        );
    };
    assert_eq!(done.job.identity.turn_id, "turn-authorized");
}
