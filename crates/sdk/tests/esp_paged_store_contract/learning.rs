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
