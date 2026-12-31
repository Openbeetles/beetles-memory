use super::*;
use bm_sdk::{
    SubjectCognition, SubjectCognitionBoundary, SubjectCognitionScope, SubjectCognitionStep,
    SubjectCognitionTurn,
};

#[derive(Default)]
struct Reviewer(AtomicUsize);
impl bm_sdk::LlmClient for Reviewer {
    fn chat(
        &self,
        _: &mut dyn LlmHttpClient,
        system: &str,
        _: &[bm_sdk::Message],
        _: Option<&[bm_sdk::ToolSpec]>,
        _: bm_sdk::ToolChoicePolicy,
    ) -> bm_sdk::Result<bm_sdk::LlmResponse> {
        assert!(system.contains("Private focus:"));
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(bm_sdk::LlmResponse {
            content: r#"{"review":{"action":"release"}}"#.into(),
            stop_reason: bm_sdk::StopReason::EndTurn,
            tool_calls: None,
        })
    }
}
impl SubjectCognition for Reviewer {
    fn authorize(
        &self,
        _: &SubjectCognitionScope<'_>,
        _: SubjectCognitionBoundary<'_>,
    ) -> bm_sdk::Result<()> {
        Ok(())
    }
    fn run(&self, t: &mut SubjectCognitionTurn<'_>) -> bm_sdk::Result<()> {
        assert_eq!(t.chat(&[])?, SubjectCognitionStep::Finished);
        Ok(())
    }
}

struct World {
    store: MemoryStoreHandle,
    clock: Arc<AtomicU64>,
    worker: Arc<MemoryRuntime>,
    governor: Arc<MemoryRuntime>,
    conversation: MemoryRuntime,
    model: Arc<Reviewer>,
}
impl World {
    fn new() -> Self {
        let store = MemoryStoreHandle::open(StoreBackendConfig::in_memory(test_profile()).unwrap())
            .unwrap();
        let clock = Arc::new(AtomicU64::new(START));
        let pair = |chat| {
            build_runtime_pair(
                store.clone(),
                SubjectRegistry::single_agent_default("owner-idle", "agent-a").unwrap(),
                clock.clone(),
                "agent-a",
                "owner-idle",
                "cli",
                chat,
            )
        };
        let (rt, gov) = pair("chat-a");
        seed_subject_for_idle_tick(&rt, "agent-a", "owner-idle", "chat-a");
        clock.store(DECISION, Ordering::SeqCst);
        finalize_user_turn(&rt, "source", "cli", "chat-a");
        let (service, _attachment) = start(
            &rt,
            &gov,
            ReviewProvider {
                initial: Some("review later".into()),
                ..Default::default()
            },
            false,
        );
        wait_for_cycle(&service, &gov, 0);
        assert_eq!(
            service
                .shutdown(Instant::now() + Duration::from_secs(4))
                .unwrap()
                .completed_jobs,
            1
        );
        clock.store(DUE, Ordering::SeqCst);
        let (worker, governor) = pair("workspace");
        let model = Arc::new(Reviewer::default());
        let conversation = Self::mount_review(&rt, store.clone(), &clock, &model, "chat-a");
        let w = Self {
            store,
            clock,
            worker,
            governor,
            conversation,
            model,
        };
        assert_eq!(w.due(), Some(DUE));
        w
    }
    fn mount_review(
        rt: &MemoryRuntime,
        store: MemoryStoreHandle,
        clock: &Arc<AtomicU64>,
        model: &Arc<Reviewer>,
        chat: &str,
    ) -> MemoryRuntime {
        let mut cap = MemoryCapabilityPolicy::strict_profile();
        cap.maintenance_enabled = true;
        MemoryRuntime::builder()
            .identity(rt.identity().clone())
            .scope(MemoryScope::new("cli", chat).unwrap())
            .store(store)
            .subject_registry(rt.subject_registry().clone())
            .subject_relationship_graph(rt.subject_relationship_graph().clone())
            .subject_id(rt.subject_id().to_owned())
            .scoped_runtime(rt.scoped_runtime().clone())
            .clock(Arc::new(TestClock(clock.clone())))
            .capability_policy(cap)
            .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
            .llm(model.clone())
            .subject_cognition(model.clone())
            .subject_model_transport(|| Ok(Box::new(ReviewProvider::default())))
            .build()
            .unwrap()
    }
    fn due(&self) -> Option<u64> {
        self.conversation
            .subject_attention_opportunity()
            .unwrap()
            .unwrap()
            .next_review_at()
    }
    fn builder(&self) -> MemoryLearningServiceBuilder {
        MemoryLearningService::builder(self.worker.clone())
            .control_authorities(
                self.governor
                    .learning_service_control_authorities()
                    .unwrap(),
            )
            .binding_source(Arc::new(FixedBindingSource))
            .credential_resolver(Arc::new(EnvironmentGovernanceCredentialResolver))
            .http_client_factory(Arc::new(ReviewProvider::default()))
            .subject_wide(true)
            .idle_autonomy_tick_enabled(true)
    }
    fn review(&self) -> bm_sdk::Result<()> {
        let op = self.conversation.subject_attention_opportunity()?.unwrap();
        assert!(op.next_review_at().unwrap() <= self.clock.load(Ordering::SeqCst));
        self.conversation
            .run_subject_cognition_turn(op, PressureLevel::Normal)
    }
}

fn offer(a: &crate::MemoryLearningAttachment) -> crate::IdleReviewOffer {
    let until = Instant::now() + Duration::from_secs(8);
    loop {
        if let Some(ticket) = a.idle_review_offer().unwrap() {
            return ticket;
        }
        assert!(Instant::now() < until, "missing review opportunity");
        std::thread::yield_now();
    }
}

fn stop(service: &MemoryLearningService) {
    service
        .shutdown(Instant::now() + Duration::from_secs(5))
        .unwrap();
}

#[test]
fn review_window_precedes_real_maintenance_and_releases_after_completion() {
    fn contract<T: Send + Sync + 'static>() {}
    contract::<crate::IdleReviewOffer>();
    let w = World::new();
    w.clock.store(DUE + 86400, Ordering::SeqCst);
    let (s, a) = w
        .builder()
        .idle_review_window(Duration::from_secs(30))
        .start()
        .unwrap();
    let first = offer(&a);
    let second = offer(&a);
    assert!(first.is_active());
    let before = first.remaining();
    a.wake().unwrap();
    wait_for_cycle(&s, &w.governor, 1);
    assert!(second.remaining() <= before);
    assert!(first.is_active());
    assert_eq!(
        a.try_with_idle_review(&first, || {
            assert!(second.is_active());
            assert!(a
                .try_with_idle_review::<()>(&second, || panic!("duplicate"))
                .unwrap()
                .is_none());
            assert!(!a.yield_to_maintenance(&second).unwrap());
            w.review()
        })
        .unwrap(),
        Some(())
    );
    assert!(!first.is_active());
    assert_eq!(w.model.0.load(Ordering::SeqCst), 1);
    assert!(wait_until(Duration::from_secs(8), || w
        .worker
        .read_autonomy_cadence()
        .unwrap()
        .last_autonomy_run_at
        == Some(DUE + 86400)));
    assert_eq!(w.due(), None);
    stop(&s);
}

fn coordinated(w: &World) -> (MemoryLearningService, crate::MemoryLearningAttachment) {
    w.clock.store(DUE + 86400, Ordering::SeqCst);
    w.builder()
        .idle_review_window(Duration::from_secs(30))
        .start()
        .unwrap()
}

fn maintained(w: &World) -> bool {
    w.worker
        .read_autonomy_cadence()
        .unwrap()
        .last_autonomy_run_at
        == Some(w.clock.load(Ordering::SeqCst))
}

fn cycles(w: &World, s: &MemoryLearningService) -> u64 {
    s.status(MemoryLearningServiceStatusRequest {
        authority: w.governor.learning_service_status_authority().unwrap(),
    })
    .unwrap()
    .cycles
}

#[test]
fn repeated_material_cannot_preempt_every_due_review() {
    let w = World::new();
    let (s, a) = coordinated(&w);
    for round in 1..=3 {
        let t = DUE + 86400 * round;
        w.clock.store(t, Ordering::SeqCst);
        a.wake().unwrap();
        let ticket = offer(&a);
        assert!(w.due().unwrap() <= t);
        assert!(!maintained(&w));
        if round == 1 {
            assert!(a.yield_to_maintenance(&ticket).unwrap());
            assert!(!a.yield_to_maintenance(&ticket).unwrap());
        } else if round == 2 {
            let error = a
                .try_with_idle_review::<()>(&ticket, || {
                    Err(bm_sdk::Error::conflict("test", "cancelled"))
                })
                .unwrap_err();
            assert_eq!(error.stage(), "test");
        } else {
            assert_eq!(
                a.try_with_idle_review(&ticket, || w.review()).unwrap(),
                Some(())
            );
        }
        assert!(wait_until(Duration::from_secs(8), || maintained(&w)));
        assert!(!ticket.is_active());
        assert_eq!(w.due(), (round < 3).then_some(t + 900));
    }
    assert_eq!(w.model.0.load(Ordering::SeqCst), 1);
    stop(&s);
}

#[test]
fn missed_scan_returns_to_worker_without_host_notification() {
    let w = World::new();
    w.clock.store(DUE + 86400, Ordering::SeqCst);
    let (s, a) = w
        .builder()
        .idle_review_window(Duration::from_millis(100))
        .start()
        .unwrap();
    assert!(wait_until(Duration::from_secs(8), || maintained(&w)));
    wait_for_cycle(&s, &w.governor, 1);
    assert!(a.idle_review_offer().unwrap().is_none());
    assert_eq!(w.model.0.load(Ordering::SeqCst), 0);
    stop(&s);
}

#[test]
fn registration_change_does_not_free_a_running_review() {
    let w = World::new();
    let (s, a) = coordinated(&w);
    let ticket = Arc::new(offer(&a));
    let (entered, ready) = std::sync::mpsc::sync_channel(0);
    let (leave, release) = std::sync::mpsc::sync_channel(0);
    let next = std::thread::scope(|scope| {
        let first = &a;
        let t = ticket.clone();
        let task = scope.spawn(move || {
            first.try_with_idle_review(&t, || {
                entered.send(()).unwrap();
                release.recv_timeout(Duration::from_secs(10)).unwrap();
                Ok(())
            })
        });
        ready.recv_timeout(Duration::from_secs(8)).unwrap();
        assert!(ticket.is_active());
        assert_eq!(a.try_with_idle_review(&ticket, || Ok(())).unwrap(), None);
        a.detach().unwrap();
        assert!(!ticket.is_active());
        let before = cycles(&w, &s);
        let next = s
            .attach_runtime(
                w.worker.clone(),
                w.governor.learning_service_control_authorities().unwrap(),
            )
            .unwrap();
        next.wake().unwrap();
        wait_for_cycle(&s, &w.governor, before);
        assert!(!maintained(&w));
        assert_eq!(next.try_with_idle_review(&ticket, || Ok(())).unwrap(), None);
        assert!(next.idle_review_offer().unwrap().is_none());
        leave.send(()).unwrap();
        assert_eq!(task.join().unwrap().unwrap(), Some(()));
        next
    });
    assert!(wait_until(Duration::from_secs(8), || maintained(&w)));
    w.clock.fetch_add(86400, Ordering::SeqCst);
    next.wake().unwrap();
    let fresh = offer(&next);
    assert!(!next.yield_to_maintenance(&ticket).unwrap());
    assert!(fresh.is_active());
    stop(&s);
    assert!(!fresh.is_active());
    assert!(next.try_with_idle_review(&fresh, || Ok(())).is_err());
}

#[test]
fn no_material_does_not_renew_on_wake_storm() {
    let w = World::new();
    let (s, a) = w
        .builder()
        .idle_review_window(Duration::from_secs(30))
        .start()
        .unwrap();
    let before = w
        .worker
        .read_autonomy_cadence()
        .unwrap()
        .last_autonomy_run_at;
    let t = offer(&a);
    assert!(a.yield_to_maintenance(&t).unwrap());
    assert!(wait_until(Duration::from_secs(8), || w
        .worker
        .read_autonomy_cadence()
        .unwrap()
        .last_cycle_disposition
        == Some(bm_sdk::AutonomyIdleDisposition::SkippedNoMaterial)));
    let count = cycles(&w, &s);
    for _ in 0..64 {
        a.wake().unwrap();
    }
    wait_for_cycle(&s, &w.governor, count);
    assert!(a.idle_review_offer().unwrap().is_none());
    assert_eq!(
        w.worker
            .read_autonomy_cadence()
            .unwrap()
            .last_autonomy_run_at,
        before
    );
    assert_eq!(w.due(), Some(DUE));
    stop(&s);
}

#[test]
fn learning_during_scan_still_runs_and_invalidates_old_opportunity() {
    let w = World::new();
    struct BlockOnce {
        entered: std::sync::mpsc::Sender<()>,
        resume: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    }
    impl GovernanceLlmHttpClientFactory for BlockOnce {
        fn build_for_endpoint(
            &self,
            _: &str,
            _: u64,
            _: usize,
        ) -> bm_sdk::Result<Box<dyn LlmHttpClient>> {
            if let Some(resume) = self.resume.lock().unwrap().take() {
                self.entered.send(()).unwrap();
                resume.recv_timeout(Duration::from_secs(8)).unwrap();
            }
            Ok(Box::new(ReviewProvider::default()))
        }
    }
    let (entered, ready) = std::sync::mpsc::channel();
    let (leave, resume) = std::sync::mpsc::channel();
    let (s, a) = w
        .builder()
        .http_client_factory(Arc::new(BlockOnce {
            entered,
            resume: Mutex::new(Some(resume)),
        }))
        .idle_review_window(Duration::from_secs(30))
        .start()
        .unwrap();
    let old = offer(&a);
    finalize_user_turn(&w.worker, "new", "cli", "workspace");
    a.wake().unwrap();
    ready.recv_timeout(Duration::from_secs(8)).unwrap();
    let during = a.try_with_idle_review(&old, || Ok(())).unwrap();
    leave.send(()).unwrap();
    assert_eq!(during, None);
    assert!(wait_until(Duration::from_secs(8), || s
        .status(MemoryLearningServiceStatusRequest {
            authority: w.governor.learning_service_status_authority().unwrap()
        })
        .unwrap()
        .completed_jobs
        > 0));
    assert!(!old.is_active());
    assert_eq!(a.try_with_idle_review(&old, || Ok(())).unwrap(), None);
    stop(&s);
}

#[test]
fn unwind_releases_and_foreign_offers_are_inert() {
    let w = World::new();
    let other = World::new();
    let (s, a) = coordinated(&w);
    let (other_service, b) = coordinated(&other);
    let t = offer(&a);
    let foreign = offer(&b);
    assert_eq!(b.try_with_idle_review(&t, || Ok(())).unwrap(), None);
    assert!(!a.yield_to_maintenance(&foreign).unwrap());
    assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(
        || a.try_with_idle_review::<()>(&t, || panic!("synthetic cancellation"))
    ))
    .is_err());
    assert!(wait_until(Duration::from_secs(8), || maintained(&w)));
    assert!(foreign.is_active());
    stop(&s);
    stop(&other_service);
}

#[test]
fn invalid_window_configuration_never_starts_a_worker() {
    let w = World::new();
    for builder in [
        w.builder().idle_review_window(Duration::ZERO),
        w.builder().idle_review_window(Duration::from_secs(61)),
        w.builder()
            .subject_wide(false)
            .idle_review_window(Duration::from_secs(1)),
        w.builder()
            .idle_autonomy_tick_enabled(false)
            .idle_review_window(Duration::from_secs(1)),
    ] {
        assert!(matches!(builder.start(),Err(e) if e.stage()=="idle_review_window"));
    }
}

#[test]
fn single_winner_among_simultaneous_readers_and_no_reentry_after_deadline() {
    let w = World::new();
    w.clock.store(DUE + 86400, Ordering::SeqCst);
    let (s, a) = w
        .builder()
        .idle_review_window(Duration::from_secs(2))
        .start()
        .unwrap();
    let alias = s
        .attach_runtime(
            w.worker.clone(),
            w.governor.learning_service_control_authorities().unwrap(),
        )
        .unwrap();
    let ticket = Arc::new(offer(&a));
    let start = std::sync::Barrier::new(2);
    let calls = AtomicUsize::new(0);
    let compete = |handle: &crate::MemoryLearningAttachment| {
        start.wait();
        handle
            .try_with_idle_review(&ticket, || {
                calls.fetch_add(1, Ordering::SeqCst);
                // Synchronize on the actual deadline; no fixed sleep decides ordering.
                let (tx, rx) = std::sync::mpsc::channel::<()>();
                while !ticket.remaining().is_zero() {
                    assert!(matches!(
                        rx.recv_timeout(ticket.remaining()),
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout)
                    ));
                }
                drop(tx);
                let count = cycles(&w, &s);
                handle.wake()?;
                wait_for_cycle(&s, &w.governor, count);
                assert!(ticket.is_active());
                assert!(!maintained(&w));
                assert!(handle.idle_review_offer()?.is_none());
                Ok(())
            })
            .unwrap()
    };
    std::thread::scope(|scope| {
        let t = scope.spawn(|| compete(&a));
        let second = compete(&alias);
        assert_ne!(t.join().unwrap(), second);
    });
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(wait_until(Duration::from_secs(8), || maintained(&w)));
    stop(&s);
}

#[test]
fn changed_business_eligibility_revokes_scan_without_changing_cooldown() {
    let w = World::new();
    let (s, a) = coordinated(&w);
    let t = offer(&a);
    let before = w.worker.read_autonomy_cadence().unwrap();
    w.clock
        .store(before.next_eligible_idle_at.unwrap() - 1, Ordering::SeqCst);
    assert!(a.try_with_idle_review(&t, || w.review()).unwrap().is_none());
    assert!(!t.is_active());
    let count = cycles(&w, &s);
    a.wake().unwrap();
    wait_for_cycle(&s, &w.governor, count);
    assert_eq!(
        w.worker
            .read_autonomy_cadence()
            .unwrap()
            .next_eligible_idle_at,
        before.next_eligible_idle_at
    );
    assert!(a.idle_review_offer().unwrap().is_none());
    stop(&s);
}

#[test]
fn withdrawn_origin_stops_sdk_even_with_a_current_window() {
    let w = World::new();
    let (s, a) = coordinated(&w);
    let t = offer(&a);
    let prior = w
        .conversation
        .subject_attention_opportunity()
        .unwrap()
        .unwrap();
    w.conversation
        .request_transcript_lifecycle(bm_sdk::MemoryTranscriptLifecycleRequest {
            memory_space_id: w.conversation.memory_space_id().into(),
            channel_id: "cli".into(),
            conversation_id: "chat-a".into(),
            turn_id: Some("source".into()),
            transition: bm_sdk::TranscriptLifecycleTransition::Mask,
            reason: "synthetic withdrawal".into(),
        })
        .unwrap();
    let result = a.try_with_idle_review(&t, || {
        w.conversation
            .run_subject_cognition_turn(prior, PressureLevel::Normal)
    });
    assert!(!matches!(result, Ok(Some(()))));
    assert_eq!(w.model.0.load(Ordering::SeqCst), 0);
    stop(&s);
}

#[test]
fn primary_window_does_not_delay_another_subjects_automatic_tick() {
    let store =
        MemoryStoreHandle::open(StoreBackendConfig::in_memory(test_profile()).unwrap()).unwrap();
    let clock = Arc::new(AtomicU64::new(START));
    let mut registry = SubjectRegistry::single_agent_default("owner-idle", "agent-a").unwrap();
    registry
        .upsert_subject(SubjectDescriptor::agent_persona(
            default_agent_subject_id("agent-b"),
            "Agent B",
        ))
        .unwrap();
    let pair = |id| {
        build_runtime_pair(
            store.clone(),
            registry.clone(),
            clock.clone(),
            id,
            "owner-idle",
            "cli",
            "chat-a",
        )
    };
    let (one, gov) = pair("agent-a");
    let (two, other) = pair("agent-b");
    seed_subject_for_idle_tick(&one, "agent-a", "owner-idle", "chat-a");
    seed_subject_for_idle_tick(&two, "agent-b", "owner-idle", "chat-a");
    clock.store(DUE + 86400, Ordering::SeqCst);
    let (s, a) = MemoryLearningService::builder(one.clone())
        .control_authorities(gov.learning_service_control_authorities().unwrap())
        .binding_source(Arc::new(FixedBindingSource))
        .credential_resolver(Arc::new(EnvironmentGovernanceCredentialResolver))
        .http_client_factory(Arc::new(ReviewProvider::default()))
        .subject_wide(true)
        .idle_autonomy_tick_enabled(true)
        .idle_review_window(Duration::from_secs(30))
        .start()
        .unwrap();
    let ticket = offer(&a);
    let b = s
        .attach_runtime(
            two.clone(),
            other.learning_service_control_authorities().unwrap(),
        )
        .unwrap();
    assert_eq!(b.try_with_idle_review(&ticket, || Ok(())).unwrap(), None);
    assert!(wait_until(Duration::from_secs(8), || two
        .read_autonomy_cadence()
        .unwrap()
        .last_autonomy_run_at
        == Some(DUE + 86400)));
    assert!(b.idle_review_offer().unwrap().is_none());
    assert!(ticket.is_active());
    assert_ne!(
        one.read_autonomy_cadence().unwrap().last_autonomy_run_at,
        Some(DUE + 86400)
    );
    stop(&s);
}

#[test]
fn maintenance_still_checks_credential_and_provider_at_commit() {
    struct Source {
        credential: bool,
        commits: AtomicUsize,
    }
    impl GovernanceBindingSource for Source {
        fn current_binding(&self) -> bm_sdk::Result<Option<GovernanceProviderBinding>> {
            let mut b = FixedBindingSource.current_binding()?.unwrap();
            if self.credential {
                b.spec.source_config_id = "protected".into();
                b.spec.endpoint = "https://governance.example.test/api".into();
                b.spec.credential_reference = Some("synthetic".into());
            }
            Ok(Some(b))
        }
        fn with_current_binding(
            &self,
            operation: &mut dyn FnMut(Option<GovernanceProviderBinding>) -> bm_sdk::Result<()>,
        ) -> bm_sdk::Result<()> {
            self.commits.fetch_add(1, Ordering::SeqCst);
            // The provider changed between the final model answer and commit.
            let mut b = self.current_binding()?.unwrap();
            b.spec.source_revision += 1;
            operation(Some(b))
        }
    }
    struct Refuse(AtomicUsize);
    impl crate::GovernanceCredentialResolver for Refuse {
        fn resolve(
            &self,
            request: &crate::GovernanceCredentialRequest,
        ) -> bm_sdk::Result<crate::ResolvedGovernanceCredential> {
            assert_eq!(request.purpose, "idle_self_runtime_tick");
            self.0.fetch_add(1, Ordering::SeqCst);
            Err(bm_sdk::Error::conflict("credential", "revoked"))
        }
    }
    for credential in [true, false] {
        let w = World::new();
        w.clock.store(DUE + 86400, Ordering::SeqCst);
        let source = Arc::new(Source {
            credential,
            commits: AtomicUsize::new(0),
        });
        let resolver = Arc::new(Refuse(AtomicUsize::new(0)));
        let http = Arc::new(ScriptedOllamaFactory::new());
        let (s, a) = w
            .builder()
            .binding_source(source.clone())
            .credential_resolver(resolver.clone())
            .http_client_factory(http.clone())
            .idle_review_window(Duration::from_secs(30))
            .start()
            .unwrap();
        let t = offer(&a);
        assert_eq!(http.calls.load(Ordering::SeqCst), 0);
        assert!(a.yield_to_maintenance(&t).unwrap());
        assert!(wait_until(Duration::from_secs(8), || cycles(&w, &s) >= 2));
        stop(&s);
        if credential {
            assert!(resolver.0.load(Ordering::SeqCst) > 0);
            assert_eq!(http.calls.load(Ordering::SeqCst), 0);
        } else {
            assert!(http.calls.load(Ordering::SeqCst) > 0);
            assert!(source.commits.load(Ordering::SeqCst) > 0);
        }
        assert!(!maintained(&w));
    }
}

#[test]
fn bounded_host_batches_keep_their_cursor_without_reserving_another_window() {
    let w = World::new();
    let (s, a) = coordinated(&w);
    let mut chats = (0..16).map(|n| format!("other-{n}")).collect::<Vec<_>>();
    chats.push("chat-a".into());
    let mut cursor = 0;
    for round in 1..=3 {
        let now = DUE + 86400 * round;
        w.clock.store(now, Ordering::SeqCst);
        a.wake().unwrap();
        let ticket = offer(&a);
        let mut ran = false;
        for chat in chats.iter().skip(cursor).take(8) {
            cursor += 1;
            let rt = World::mount_review(&w.worker, w.store.clone(), &w.clock, &w.model, chat);
            let Some(at) = rt
                .subject_attention_opportunity()
                .unwrap()
                .and_then(|op| op.next_review_at())
            else {
                continue;
            };
            if at <= now {
                ran = a
                    .try_with_idle_review(&ticket, || {
                        let fresh = rt.subject_attention_opportunity()?.unwrap();
                        rt.run_subject_cognition_turn(fresh, PressureLevel::Normal)
                    })
                    .unwrap()
                    .is_some();
                break;
            }
        }
        if !ran {
            assert!(a.yield_to_maintenance(&ticket).unwrap());
        }
        assert_eq!(ran, round == 3);
        assert!(wait_until(Duration::from_secs(8), || maintained(&w)));
    }
    assert_eq!(cursor, 17);
    assert_eq!(w.model.0.load(Ordering::SeqCst), 1);
    stop(&s);
}
