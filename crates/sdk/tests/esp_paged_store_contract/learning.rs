use super::*;
use std::time::Duration;

struct YieldingPort(usize);

impl GovernanceExecutionPort for YieldingPort {
    fn execute(
        &mut self,
        _: &AuthorizedGovernanceEnvelope,
        _: &ImmutableGovernanceExecutionBinding,
        _: &GovernanceEgressAuthority,
        _: &mut dyn GovernanceExecutionOperation,
    ) -> std::result::Result<(), GovernanceExecutionPortFailure> {
        self.0 += 1;
        Err(GovernanceExecutionPortFailure::Yielded {
            reason: CooperativeYieldReason::HostRequestedDeferral,
            retry_after_secs: 30,
        })
    }
}

#[test]
fn reopened_compact_learning_waits_for_its_durable_deadline() {
    let flash = Arc::new(Flash::default());
    let firmware = Arc::new(Firmware::default());
    let clock = Arc::new(TestClock(AtomicU64::new(1_800_000_001)));
    let open = || {
        Arc::new(mount(
            handle(flash.clone(), firmware.clone()).unwrap(),
            clock.clone(),
        ))
    };
    let cycle = |engine: &MemoryLearningEngine, port: &mut YieldingPort| {
        engine
            .run_due_cycle(
                MemoryLearningCycleRequest {
                    lease_owner: "compact-scheduler".into(),
                    lease_duration_secs: 60,
                },
                port,
            )
            .unwrap()
    };
    let runtime = open();
    runtime
        .install_governance_binding(MemoryGovernanceBindingInstallRequest {
            source_owner_id: "test-deployment".into(),
            source_config_id: "single-provider".into(),
            source_revision: 1,
            protocol: PostTurnGovernanceProviderProtocolV1::OllamaNative,
            endpoint: "http://127.0.0.1:11434/api".into(),
            model_id: "synthetic".into(),
            credential_reference: None,
            request_timeout_ms: 5_000,
            max_input_tokens: 1024,
            max_output_tokens: 256,
            provider_permission_generation: 1,
        })
        .unwrap();
    runtime.finalize_turn(turn(&runtime, "long", 1)).unwrap();
    let mut port = YieldingPort(0);
    let engine = MemoryLearningEngine::attach(runtime).unwrap();
    let first = cycle(&engine, &mut port);
    assert!(
        matches!(*first.outcome, MemoryLearningCycleOutcome::Yielded(_)),
        "{:?}",
        first.outcome
    );
    assert_eq!(
        first.next_wake,
        MemoryLearningWake::After(Duration::from_secs(30))
    );
    drop(engine);

    let engine = MemoryLearningEngine::attach(open()).unwrap();
    let waiting = cycle(&engine, &mut port);
    assert!(matches!(
        *waiting.outcome,
        MemoryLearningCycleOutcome::Idle { .. }
    ));
    assert_eq!(
        waiting.next_wake,
        MemoryLearningWake::After(Duration::from_secs(30))
    );
    assert_eq!(port.0, 1);
    clock.0.fetch_add(30, SeqCst);
    assert!(matches!(
        *cycle(&engine, &mut port).outcome,
        MemoryLearningCycleOutcome::Yielded(_)
    ));
    assert_eq!(port.0, 2);
}

#[test]
fn compact_subject_learning_writes_the_source_relationship_when_chat_ids_match() {
    struct LocalModel(AtomicU64);
    impl LlmClient for LocalModel {
        fn chat(
            &self,
            _: &mut dyn LlmHttpClient,
            _: &str,
            _: &[Message],
            _: Option<&[ToolSpec]>,
            _: ToolChoicePolicy,
        ) -> Result<LlmResponse> {
            self.0.fetch_add(1, SeqCst);
            Ok(LlmResponse {
                content: r#"{"soul_pulse":{"outer_voice_tone":"channel-specific steady speech"}}"#
                    .into(),
                stop_reason: StopReason::EndTurn,
                tool_calls: None,
            })
        }
    }
    struct NoNetwork;
    impl LlmHttpClient for NoNetwork {
        fn do_post(
            &mut self,
            _: &str,
            _: &[(&str, &str)],
            _: &[u8],
        ) -> Result<(u16, ResponseBody)> {
            panic!("local model uses no network")
        }
    }
    struct Port<'a>(&'a LocalModel);
    impl GovernanceExecutionPort for Port<'_> {
        fn execute(
            &mut self,
            _: &AuthorizedGovernanceEnvelope,
            _: &ImmutableGovernanceExecutionBinding,
            egress: &GovernanceEgressAuthority,
            operation: &mut dyn GovernanceExecutionOperation,
        ) -> std::result::Result<(), GovernanceExecutionPortFailure> {
            egress.revalidate_before_egress()?;
            operation.run(&mut NoNetwork, self.0)?;
            Ok(())
        }
    }

    let store = handle(Arc::new(Flash::default()), Arc::new(Firmware::default())).unwrap();
    let clock = Arc::new(TestClock(AtomicU64::new(1_800_000_001)));
    let worker = Arc::new(mount(store.clone(), clock.clone()));
    let source = MemoryRuntime::builder()
        .identity(MemoryIdentity::new("agent", "owner").unwrap())
        .scope(
            MemoryScope::new("web", "test")
                .unwrap()
                .with_conversation_id("long")
                .unwrap(),
        )
        .clock(clock)
        .store(store)
        .build()
        .unwrap();
    source
        .provision_subject_soul(SubjectSoulProvisionIntentV1::Founding {
            operation_id: "foundation-cross-channel".into(),
            human_actor_subject_id: primary_human_subject_id("owner"),
            charter: Box::new(
                SubjectSoulFoundingCharterSeedV1 {
                    identity_anchor: Some("steady host assistant".into()),
                    ..Default::default()
                }
                .canonicalize()
                .unwrap(),
            ),
            source_asserted_at: None,
        })
        .unwrap();
    worker
        .install_governance_binding(MemoryGovernanceBindingInstallRequest {
            source_owner_id: "fixture".into(),
            source_config_id: "local".into(),
            source_revision: 1,
            protocol: PostTurnGovernanceProviderProtocolV1::OllamaNative,
            endpoint: "http://127.0.0.1:11434/api".into(),
            model_id: "fixture".into(),
            credential_reference: None,
            request_timeout_ms: 5_000,
            max_input_tokens: 1024,
            max_output_tokens: 256,
            provider_permission_generation: 1,
        })
        .unwrap();
    let project = |runtime: &MemoryRuntime, turn_id: &str| {
        runtime
            .project(MemoryProjectionRequest {
                binding: ProceduralProjectionBindingV1::Turn {
                    turn_id: turn_id.into(),
                },
                temporal_operation: MemoryRecallTemporalOperation::Current,
                user_query: "Please speak steadily when we discuss the workshop plan".into(),
                system_max_len: 8192,
                recent_messages_limit: 2,
                pressure: PressureLevel::Normal,
                mode_input: Default::default(),
                structured_query_facets: Vec::new(),
                tool_registry_refs: Vec::new(),
            })
            .unwrap()
    };
    let mut input = turn(&source, "long", 1);
    input.turn.conversation.channel = "web".into();
    input.turn.source.channel = "web".into();
    input.turn.input_messages[0].content =
        "Please speak steadily when we discuss the workshop plan".into();
    input.turn.assistant_messages[0].message.content =
        "I will speak steadily while we review the work together.".into();
    let projected = project(&source, &input.turn.turn_id);
    let receipt = projected.report().selection_receipt().unwrap();
    assert!(receipt.soul_source_admission.is_some());
    input.learning.selection_receipt = Some(receipt.clone());
    source.finalize_turn(input).unwrap();
    let model = LocalModel(AtomicU64::new(0));
    let start = std::sync::Barrier::new(2);
    let cycle = |name: &str| {
        let engine = MemoryLearningEngine::attach_subject_wide(worker.clone()).unwrap();
        start.wait();
        engine.run_due_cycle(
            MemoryLearningCycleRequest {
                lease_owner: name.into(),
                lease_duration_secs: 60,
            },
            &mut Port(&model),
        )
    };
    let completed = std::thread::scope(|scope| {
        let first = scope.spawn(|| cycle("first-compact-worker"));
        let second = scope.spawn(|| cycle("second-compact-worker"));
        [first.join().unwrap(), second.join().unwrap()]
            .into_iter()
            .filter(|result| {
                result.as_ref().is_ok_and(|report| {
                    matches!(*report.outcome, MemoryLearningCycleOutcome::Completed(_))
                })
            })
            .count()
    });
    assert_eq!(completed, 1);
    assert_eq!(model.0.load(SeqCst), 1);

    assert!(project(&source, "after-source")
        .provider_payload()
        .system_memory_block()
        .contains("channel-specific steady speech"));
    assert!(!project(&worker, "after-worker")
        .provider_payload()
        .system_memory_block()
        .contains("channel-specific steady speech"));
}

#[test]
fn compact_subject_worker_blocks_disclosure_denied_source_and_fences_pre_egress_withdrawal() {
    struct CountingModel(AtomicU64);
    impl LlmClient for CountingModel {
        fn chat(
            &self,
            _: &mut dyn LlmHttpClient,
            _: &str,
            _: &[Message],
            _: Option<&[ToolSpec]>,
            _: ToolChoicePolicy,
        ) -> Result<LlmResponse> {
            self.0.fetch_add(1, SeqCst);
            Ok(LlmResponse {
                content: "{}".into(),
                stop_reason: StopReason::EndTurn,
                tool_calls: None,
            })
        }
    }
    struct NoNetwork;
    impl LlmHttpClient for NoNetwork {
        fn do_post(
            &mut self,
            _: &str,
            _: &[(&str, &str)],
            _: &[u8],
        ) -> Result<(u16, ResponseBody)> {
            panic!("local model uses no network")
        }
    }
    struct WithdrawingPort<'a> {
        model: &'a CountingModel,
        runtime: &'a MemoryRuntime,
        withdraw_turn_id: Option<String>,
    }
    impl GovernanceExecutionPort for WithdrawingPort<'_> {
        fn execute(
            &mut self,
            _: &AuthorizedGovernanceEnvelope,
            _: &ImmutableGovernanceExecutionBinding,
            egress: &GovernanceEgressAuthority,
            operation: &mut dyn GovernanceExecutionOperation,
        ) -> std::result::Result<(), GovernanceExecutionPortFailure> {
            if let Some(turn_id) = self.withdraw_turn_id.take() {
                self.runtime
                    .request_transcript_lifecycle(MemoryTranscriptLifecycleRequest {
                        memory_space_id: self.runtime.memory_space_id().into(),
                        channel_id: "chat".into(),
                        conversation_id: "long".into(),
                        turn_id: Some(turn_id),
                        transition: TranscriptLifecycleTransition::Mask,
                        reason: "pre_egress_withdraw".into(),
                    })
                    .unwrap();
            }
            egress.revalidate_before_egress()?;
            operation.run(&mut NoNetwork, self.model)?;
            Ok(())
        }
    }

    let store = handle(Arc::new(Flash::default()), Arc::new(Firmware::default())).unwrap();
    let clock = Arc::new(TestClock(AtomicU64::new(1_800_000_001)));
    let worker = Arc::new(mount(store.clone(), clock.clone()));
    worker
        .install_governance_binding(MemoryGovernanceBindingInstallRequest {
            source_owner_id: "fixture".into(),
            source_config_id: "local".into(),
            source_revision: 1,
            protocol: PostTurnGovernanceProviderProtocolV1::OllamaNative,
            endpoint: "http://127.0.0.1:11434/api".into(),
            model_id: "fixture".into(),
            credential_reference: None,
            request_timeout_ms: 5_000,
            max_input_tokens: 1024,
            max_output_tokens: 256,
            provider_permission_generation: 1,
        })
        .unwrap();

    let mut no_disclosure = MemoryPrivacyPolicy::standard_private_boundary();
    no_disclosure.governance_model_disclosure_allowed = false;
    let denied_source = MemoryRuntime::builder()
        .identity(MemoryIdentity::new("agent", "owner").unwrap())
        .scope(
            MemoryScope::new("web", "test")
                .unwrap()
                .with_conversation_id("long")
                .unwrap(),
        )
        .privacy_policy(no_disclosure)
        .clock(clock.clone())
        .store(store)
        .build()
        .unwrap();
    let mut denied_input = turn(&denied_source, "long", 1);
    denied_input.turn.turn_id = "denied-turn".into();
    denied_input.turn.conversation.channel = "web".into();
    denied_input.turn.source.channel = "web".into();
    let denied_report = denied_source.finalize_turn(denied_input).unwrap();
    let denied_job_id = denied_report.memory_consolidation.job_id.unwrap();

    let model = CountingModel(AtomicU64::new(0));
    let engine = MemoryLearningEngine::attach_subject_wide(worker.clone()).unwrap();
    let first = engine
        .run_due_cycle(
            MemoryLearningCycleRequest {
                lease_owner: "esp-privacy-fence".into(),
                lease_duration_secs: 60,
            },
            &mut WithdrawingPort {
                model: &model,
                runtime: &worker,
                withdraw_turn_id: None,
            },
        )
        .unwrap();
    let MemoryLearningCycleOutcome::Blocked(blocked) = *first.outcome else {
        panic!(
            "disclosure-denied source job must block on policy: {:?}",
            first.outcome
        );
    };
    assert_eq!(blocked.job.job_id, denied_job_id);
    assert_eq!(
        blocked.job.status,
        PostTurnGovernanceJobStatusV2::BlockedPolicy
    );
    assert_eq!(model.0.load(SeqCst), 0);

    clock.0.fetch_add(5, SeqCst);
    let mut own_input = turn(&worker, "long", 2);
    own_input.turn.turn_id = "withdrawn-turn".into();
    let own_job_id = worker
        .finalize_turn(own_input)
        .unwrap()
        .memory_consolidation
        .job_id
        .unwrap();
    let second = engine
        .run_due_cycle(
            MemoryLearningCycleRequest {
                lease_owner: "esp-withdraw-fence".into(),
                lease_duration_secs: 60,
            },
            &mut WithdrawingPort {
                model: &model,
                runtime: &worker,
                withdraw_turn_id: Some("withdrawn-turn".into()),
            },
        )
        .unwrap();
    assert_eq!(
        model.0.load(SeqCst),
        0,
        "withdrawn turn must never reach LLM: {second:?}"
    );
    let status = worker
        .governance_job_status(MemoryGovernanceJobStatusRequest { job_id: own_job_id })
        .unwrap()
        .job;
    assert_eq!(status.status, PostTurnGovernanceJobStatusV2::Cancelled);
    assert!(status.lease_owner.is_none());
    assert!(status.attempt_authority.is_none());

    // Two concurrent workers racing to resume a BlockedCapability job must complete once
    // and never clobber Succeeded/Leased back to Pending.
    struct UnavailablePort;
    impl GovernanceExecutionPort for UnavailablePort {
        fn execute(
            &mut self,
            _: &AuthorizedGovernanceEnvelope,
            _: &ImmutableGovernanceExecutionBinding,
            _: &GovernanceEgressAuthority,
            _: &mut dyn GovernanceExecutionOperation,
        ) -> std::result::Result<(), GovernanceExecutionPortFailure> {
            Err(GovernanceExecutionPortFailure::CapabilityUnavailable)
        }
    }
    clock.0.fetch_add(5, SeqCst);
    let mut cap_input = turn(&worker, "long", 3);
    cap_input.turn.turn_id = "cap-race-turn".into();
    let cap_job_id = worker
        .finalize_turn(cap_input)
        .unwrap()
        .memory_consolidation
        .job_id
        .unwrap();
    let parked = engine
        .run_due_cycle(
            MemoryLearningCycleRequest {
                lease_owner: "esp-cap-park".into(),
                lease_duration_secs: 60,
            },
            &mut UnavailablePort,
        )
        .unwrap();
    assert!(matches!(
        *parked.outcome,
        MemoryLearningCycleOutcome::Blocked(ref b)
            if b.job.status == PostTurnGovernanceJobStatusV2::BlockedCapability
    ));

    let start = std::sync::Barrier::new(2);
    let race = |owner: &str| {
        let race_engine = MemoryLearningEngine::attach_subject_wide(worker.clone()).unwrap();
        start.wait();
        race_engine
            .run_due_cycle(
                MemoryLearningCycleRequest {
                    lease_owner: owner.into(),
                    lease_duration_secs: 60,
                },
                &mut WithdrawingPort {
                    model: &model,
                    runtime: &worker,
                    withdraw_turn_id: None,
                },
            )
            .unwrap()
    };
    let completed = std::thread::scope(|scope| {
        let a = scope.spawn(|| race("cap-racer-a"));
        let b = scope.spawn(|| race("cap-racer-b"));
        [a.join().unwrap(), b.join().unwrap()]
            .into_iter()
            .filter(|report| matches!(*report.outcome, MemoryLearningCycleOutcome::Completed(_)))
            .count()
    });
    assert_eq!(completed, 1);
    assert_eq!(model.0.load(SeqCst), 1);
    let final_cap = worker
        .governance_job_status(MemoryGovernanceJobStatusRequest { job_id: cap_job_id })
        .unwrap()
        .job;
    assert_eq!(final_cap.status, PostTurnGovernanceJobStatusV2::Succeeded);
}
