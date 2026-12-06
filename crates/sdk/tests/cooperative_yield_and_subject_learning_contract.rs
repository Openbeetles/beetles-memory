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
