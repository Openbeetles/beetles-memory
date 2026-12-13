//! Entry dispatches real post-reply and idle governance through SQLite.
//! The synthetic provider sees only its official HTTP request after restart.
use super::*;
use std::sync::Mutex;

const START: u64 = 1_800_000_000;
const DECISION: u64 = START + 7_600;
// Intentionally different from the 900 second strategy interval.
const INTERVAL: u64 = 1_200;
const DUE: u64 = DECISION + INTERVAL;

#[derive(Clone, Default)]
struct ReviewProvider {
    initial: Option<String>,
    due: Arc<Mutex<Vec<String>>>,
}

impl GovernanceLlmHttpClientFactory for ReviewProvider {
    fn build_for_endpoint(
        &self,
        _: &str,
        _: u64,
        _: usize,
    ) -> bm_sdk::Result<Box<dyn LlmHttpClient>> {
        Ok(Box::new(self.clone()))
    }
}

impl LlmHttpClient for ReviewProvider {
    fn do_post(
        &mut self,
        url: &str,
        headers: &[(&str, &str)],
        body: &[u8],
    ) -> bm_sdk::Result<(u16, ResponseBody)> {
        let request: serde_json::Value = serde_json::from_slice(body).unwrap();
        let system = request["messages"][0]["content"].as_str().unwrap();
        if !system.contains("inward autonomy runtime") {
            return ScriptedOllamaHttp {
                calls: Arc::new(AtomicUsize::new(0)),
            }
            .do_post(url, headers, body);
        }
        let input = request["messages"].as_array().unwrap().last().unwrap()["content"]
            .as_str()
            .unwrap();
        let state = input.lines().find_map(|s| s.strip_prefix("Review state: "));
        let private = input
            .lines()
            .find_map(|s| s.strip_prefix("Private focus: "));
        if self.initial.is_none() && state != Some("due") {
            assert!(private.is_none());
        }
        let content = match (state, &self.initial) {
            (Some("available"), Some(text)) => serde_json::json!({
                "review": {"action": "revisit", "focus": text, "after_secs": INTERVAL}
            }),
            (Some("due"), None) => {
                let restored: String = serde_json::from_str(private.expect("due focus")).unwrap();
                let mut due = self.due.lock().unwrap();
                due.push(restored);
                if due.len() == 1 {
                    serde_json::json!({"review": {"action": "reschedule", "after_secs": INTERVAL}})
                } else {
                    serde_json::json!({"review": {"action": "release"}})
                }
            }
            _ => serde_json::json!({}),
        };
        let payload = serde_json::json!({
            "message": { "role": "assistant", "content": content.to_string() },
            "done_reason": "stop"
        });
        Ok((
            200,
            ResponseBody::Heap(serde_json::to_vec(&payload).unwrap()),
        ))
    }

    fn do_post_streaming(
        &mut self,
        _: &str,
        _: &[(&str, &str)],
        _: &[u8],
        _: Option<usize>,
        _: &mut dyn FnMut(&[u8]) -> bm_sdk::Result<()>,
    ) -> bm_sdk::Result<u16> {
        unreachable!("unexpected streaming request")
    }
}

fn mount(
    config: &StoreBackendConfig,
    clock: &Arc<AtomicU64>,
) -> (Arc<MemoryRuntime>, Arc<MemoryRuntime>) {
    build_runtime_pair(
        MemoryStoreHandle::open(config.clone()).unwrap(),
        SubjectRegistry::single_agent_default("owner-idle", "agent-a").unwrap(),
        Arc::clone(clock),
        "agent-a",
        "owner-idle",
        "cli",
        "chat-a",
    )
}

fn start(
    runtime: &Arc<MemoryRuntime>,
    governor: &MemoryRuntime,
    provider: ReviewProvider,
    idle: bool,
) -> (MemoryLearningService, crate::MemoryLearningAttachment) {
    MemoryLearningService::builder(Arc::clone(runtime))
        .control_authorities(governor.learning_service_control_authorities().unwrap())
        .binding_source(Arc::new(FixedBindingSource))
        .credential_resolver(Arc::new(EnvironmentGovernanceCredentialResolver))
        .http_client_factory(Arc::new(provider))
        .idle_autonomy_tick_enabled(idle)
        .start()
        .unwrap()
}

fn wait_for_cycle(service: &MemoryLearningService, governor: &MemoryRuntime, before: u64) -> u64 {
    let status = || {
        service
            .status(MemoryLearningServiceStatusRequest {
                authority: governor.learning_service_status_authority().unwrap(),
            })
            .unwrap()
    };
    assert!(wait_until(Duration::from_secs(8), || status().cycles > before));
    let report = status();
    assert_eq!(
        report.failed_jobs + report.retrying_jobs + report.blocked_jobs,
        0
    );
    assert!(!report.reason.starts_with("learning_cycle_failed:"));
    report.cycles
}

#[test]
fn managed_post_reply_focus_survives_restart_and_idle_reschedules_then_releases() {
    for subject_thought in ["Check the water level", "Recheck the compiler output"] {
        exercise_focus(subject_thought, false);
    }
}

#[test]
fn managed_focus_stops_on_origin_withdrawal_before_restart() {
    exercise_focus("Check the water level", true);
}

fn exercise_focus(thought: &str, withdraw: bool) {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let root = std::env::temp_dir().join(format!(
        "entry-focus-{}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&root).unwrap();
    let config = StoreBackendConfig::sqlite(root.join("memory.db"), test_profile()).unwrap();
    let clock = Arc::new(AtomicU64::new(START));
    {
        let (runtime, governor) = mount(&config, &clock);
        seed_subject_for_idle_tick(&runtime, "agent-a", "owner-idle", "chat-a");
        clock.store(DECISION, Ordering::SeqCst);
        finalize_user_turn(&runtime, "source", "cli", "chat-a");
        let producer = ReviewProvider {
            initial: Some(thought.to_owned()),
            ..Default::default()
        };
        let (service, _attachment) = start(&runtime, &governor, producer, false);
        wait_for_cycle(&service, &governor, 0);
        let report = service
            .shutdown(Instant::now() + Duration::from_secs(4))
            .unwrap();
        assert_eq!(report.completed_jobs, 1);
    }

    // The receiving provider has neither the producer nor its expected thought.
    let reader = ReviewProvider::default();
    let eligible = {
        clock.store(DUE - 1, Ordering::SeqCst);
        let (runtime, governor) = mount(&config, &clock);
        let (service, _attachment) = start(&runtime, &governor, reader.clone(), true);
        wait_for_cycle(&service, &governor, 0);
        service
            .shutdown(Instant::now() + Duration::from_secs(4))
            .unwrap();
        assert!(reader.due.lock().unwrap().is_empty());
        // Other legitimate maintenance on restart can advance the cooldown.
        // Being due never overrides that policy.
        let cadence = runtime.read_autonomy_cadence().unwrap();
        if withdraw {
            runtime
                .request_transcript_lifecycle(bm_sdk::MemoryTranscriptLifecycleRequest {
                    memory_space_id: runtime.memory_space_id().into(),
                    channel_id: "cli".into(),
                    conversation_id: "chat-a".into(),
                    turn_id: Some("source".into()),
                    transition: bm_sdk::TranscriptLifecycleTransition::Mask,
                    reason: "withdraw focus origin".into(),
                })
                .unwrap();
        }
        cadence.next_eligible_idle_at.unwrap().max(DUE)
    };
    if !withdraw {
        clock.store(eligible - 1, Ordering::SeqCst);
        let (runtime, governor) = mount(&config, &clock);
        let (service, _attachment) = start(&runtime, &governor, reader.clone(), true);
        let before = wait_for_cycle(&service, &governor, 0);
        assert!(reader.due.lock().unwrap().is_empty());
        clock.store(eligible, Ordering::SeqCst);
        // Keep the default 60 s reconciliation fallback. The SDK deadline must
        // wake the live worker itself, without a manual wake or another turn.
        wait_for_cycle(&service, &governor, before);
        service
            .shutdown(Instant::now() + Duration::from_secs(4))
            .unwrap();
        assert!(reader.due.lock().unwrap().as_slice() == [thought]);
    }
    for (offset, count) in [(0, 1), (INTERVAL, 2), (2 * INTERVAL, 2)] {
        clock.store(eligible + offset, Ordering::SeqCst);
        let (runtime, governor) = mount(&config, &clock);
        let (service, _attachment) = start(&runtime, &governor, reader.clone(), true);
        wait_for_cycle(&service, &governor, 0);
        service
            .shutdown(Instant::now() + Duration::from_secs(4))
            .unwrap();
        let due = reader.due.lock().unwrap();
        assert_eq!(due.len(), if withdraw { 0 } else { count });
        assert!(due.iter().all(|received| received == thought));
    }
    std::fs::remove_dir_all(root).unwrap();
}

mod idle_review;
