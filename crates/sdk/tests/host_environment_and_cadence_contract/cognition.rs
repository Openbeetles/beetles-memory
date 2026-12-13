use super::standard_idle::future::{seed, Fixture, DUE};
use super::*;
use bm_sdk::{
    Error, LlmClient, LlmHttpClient, LlmResponse, Message, StopReason, SubjectCognition,
    SubjectCognitionBoundary as Boundary, SubjectCognitionScope, SubjectCognitionStep as Step,
    SubjectCognitionTurn, ToolCall, ToolChoicePolicy, ToolSpec,
};
use std::sync::atomic::{AtomicUsize, Ordering};

type Hook = Mutex<Option<Box<dyn FnOnce() + Send>>>;
fn fire(hook: &Hook) {
    let action = hook.lock().unwrap().take();
    if let Some(action) = action {
        action();
    }
}
#[derive(Default)]
struct Consumer {
    calls: AtomicUsize,
    runs: AtomicUsize,
    effects: Mutex<Vec<String>>,
    before_tool: Hook,
    during_policy: Hook,
    after_tool: Hook,
    after_answer: Hook,
    before_model: Hook,
    in_network: Hook,
    during_execution: Hook,
    during_result: Hook,
    deny_result: bool,
    unknown: bool,
    network: bool,
    swallowed_denial: bool,
    revoked_history: bool,
    sent: Arc<AtomicUsize>,
    skill: bool,
    sensitive: bool,
    network_attempts: AtomicUsize,
    deny: bool,
    no_tools: bool,
    repeat: bool,
    bad_call: bool,
}

impl LlmClient for Consumer {
    fn chat(
        &self,
        http: &mut dyn LlmHttpClient,
        system: &str,
        history: &[Message],
        tools: Option<&[ToolSpec]>,
        _: ToolChoicePolicy,
    ) -> Result<LlmResponse> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        assert!(!system.contains("Latest user:"));
        assert!(history.iter().all(|m| m.role != "user"));
        let focus: String = serde_json::from_str(
            system
                .lines()
                .find_map(|l| l.strip_prefix("Private focus: "))
                .unwrap(),
        )
        .unwrap();
        if self.swallowed_denial {
            assert!(http
                .do_post("https://model.invalid", &[], b"attempt")
                .is_err());
        }
        if self.network {
            http.do_post("https://model.invalid", &[], b"synthetic")?;
            http.do_post_streaming(
                "https://model.invalid",
                &[],
                b"retry",
                None,
                &mut |_| Ok(()),
            )?;
        }
        let key = focus.split_whitespace().last().unwrap();
        let mut answer = LlmResponse {
            content: "{}".into(),
            stop_reason: StopReason::EndTurn,
            tool_calls: None,
        };
        if let Some(tools) = tools {
            if self.skill && history.is_empty() {
                assert_eq!(tools[0].name, "read_skill");
                answer.stop_reason = StopReason::ToolUse;
                answer.tool_calls = Some(vec![ToolCall {
                    id: "skill-1".into(),
                    name: tools[0].name.clone(),
                    input: "{}".into(),
                }]);
                return Ok(answer);
            }
            let history = if self.skill {
                let skill: serde_json::Value = serde_json::from_str(&history[1].content).unwrap();
                assert_eq!(skill["id"], "skill-1");
                assert_eq!(skill["result"], "Read the available measurement.");
                &history[2..]
            } else {
                history
            };
            let tool = tools.iter().find(|t| t.description.ends_with(key)).unwrap();
            if history.is_empty() {
                answer.content = "private reasoning never leaves".into();
                answer.stop_reason = StopReason::ToolUse;
                answer.tool_calls = Some(vec![ToolCall {
                    id: "call-1".into(),
                    name: if self.bad_call {
                        "unlisted".into()
                    } else {
                        tool.name.clone()
                    },
                    input: if self.sensitive {
                        serde_json::json!({"query":focus}).to_string()
                    } else {
                        r#"{"fresh":true}"#.into()
                    },
                }]);
            } else {
                assert_eq!(history.len(), 2);
                assert_eq!(history[0].role, "assistant");
                assert_eq!(history[1].role, "tool");
                assert!(!history[0].content.contains("private reasoning"));
                let observation: serde_json::Value =
                    serde_json::from_str(&history[1].content).unwrap();
                assert_eq!(observation["id"], "call-1");
                let seconds: u64 = observation["result"].as_str().unwrap().parse().unwrap();
                answer.content =
                    serde_json::json!({"review":{"action":"reschedule","after_secs":seconds}})
                        .to_string();
            }
        }
        Ok(answer)
    }
}

impl SubjectCognition for Consumer {
    fn authorize(&self, scope: &SubjectCognitionScope<'_>, boundary: Boundary<'_>) -> Result<()> {
        assert_eq!(scope.subject.subject_id, scope.mount.mounted_subject_id);
        assert_eq!(scope.actor.subject_id, scope.mount.actor_subject_id);
        assert_eq!(scope.scope.chat_id, "idle-contract");
        assert!(scope.generation > 0);
        if let Boundary::Network {
            url,
            history,
            tools,
        } = boundary
        {
            assert_eq!(url, "https://model.invalid");
            if self.swallowed_denial {
                return Err(Error::config("denied", "PRIVATE provider"));
            }
            let attempt = self.network_attempts.fetch_add(1, Ordering::SeqCst);
            if self.revoked_history && !history.is_empty() && attempt == 3 {
                assert_eq!(tools.len(), 2);
                assert!(history[1].content.contains("37"));
                return Err(Error::config("denied", "result no longer permitted"));
            }
            if attempt == 1 {
                fire(&self.in_network);
            }
        }
        if let Boundary::Result { .. } = boundary {
            fire(&self.during_result);
            if self.deny_result {
                return Err(Error::config("result", "PRIVATE result"));
            }
        }
        if let Boundary::Tool {
            spec,
            call,
            history,
        } = boundary
        {
            if self.skill && call.name != "read_skill" {
                assert_eq!(history.len(), 2);
                if self.revoked_history {
                    return Err(Error::config("denied", "skill revoked"));
                }
            }
            fire(&self.during_policy);
            assert_eq!(spec.name, call.name);
            if call.input.contains("PRIVATE") || self.deny {
                return Err(Error::config("deny", "PRIVATE policy detail"));
            }
        }
        Ok(())
    }
    fn run(&self, turn: &mut SubjectCognitionTurn<'_>) -> Result<()> {
        self.runs.fetch_add(1, Ordering::SeqCst);
        let tools: Vec<_> = if self.no_tools {
            vec![]
        } else {
            [("sensor", "light"), ("report", "build")]
                .into_iter()
                .map(|(name, key)| ToolSpec {
                    name: name.into(),
                    description: format!("read {key}"),
                    parameters_json: r#"{"type":"object"}"#.into(),
                })
                .collect()
        };
        fire(&self.before_model);
        if self.skill {
            let read = ToolSpec {
                name: "read_skill".into(),
                description: "read skill".into(),
                parameters_json: r#"{"type":"object"}"#.into(),
            };
            assert_eq!(turn.chat(&[read])?, Step::Tool);
            turn.with_tool(|call| {
                assert_eq!(call.name, "read_skill");
                Ok("Read the available measurement.".into())
            })?;
        }
        if turn.chat(&tools)? == Step::Tool {
            fire(&self.before_tool);
            turn.with_tool(|call| {
                assert_eq!(call.input, r#"{"fresh":true}"#);
                self.effects.lock().unwrap().push(call.name.clone());
                fire(&self.during_execution);
                if self.unknown {
                    return Err(Error::config("unknown", "PRIVATE unknown"));
                }
                Ok(match call.name.as_str() {
                    "sensor" => "37",
                    "report" => "73",
                    _ => unreachable!(),
                }
                .into())
            })?;
            if self.repeat {
                let _ = turn.with_tool(|_| panic!("second dispatch"));
            }
            fire(&self.after_tool);
            assert_eq!(turn.chat(&tools)?, Step::Finished);
        }
        fire(&self.after_answer);
        Ok(())
    }
}

fn open(f: &Fixture, c: Arc<Consumer>) -> MemoryRuntime {
    mount(f, c, "idle-contract")
}
fn mount(f: &Fixture, c: Arc<Consumer>, chat: &str) -> MemoryRuntime {
    let mut cap = MemoryCapabilityPolicy::strict_profile();
    cap.maintenance_enabled = true;
    let sent = c.sent.clone();
    MemoryRuntime::builder()
        .identity(MemoryIdentity::new("idle-agent", "idle-owner").unwrap())
        .scope(MemoryScope::new("local", chat).unwrap())
        .store(f.store())
        .clock(support::fixed_clock(DUE))
        .llm(c.clone())
        .subject_cognition(c)
        .subject_model_transport(move || Ok(Box::new(CountingTransport(sent.clone()))))
        .capability_policy(cap)
        .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
        .build()
        .unwrap()
}

fn run(runtime: &MemoryRuntime) -> Result<()> {
    runtime.run_subject_cognition_turn(
        runtime.subject_attention_opportunity()?.unwrap(),
        PressureLevel::Normal,
    )
}

#[test]
fn one_blind_consumer_uses_the_same_capabilities_and_reconsiders_real_results() {
    let c = Arc::new(Consumer::default());
    for (topic, name, delay) in [
        ("PRIVATE check light", "sensor", 37),
        ("PRIVATE check build", "report", 73),
    ] {
        let f = seed(Some(topic));
        let runtime = open(&f, c.clone());
        run(&runtime).unwrap();
        assert_eq!(c.effects.lock().unwrap().pop().as_deref(), Some(name));
        drop(runtime);
        assert_eq!(super::subject_turn::review_at(&f, DUE), Some(DUE + delay));
    }
    assert_eq!(c.calls.load(Ordering::SeqCst), 4);
}

#[test]
fn withdrawal_at_each_boundary_stops_further_disclosure() {
    for point in 0..7 {
        let f = seed(Some("PRIVATE check light"));
        let c = Arc::new(Consumer {
            network: point == 6,
            ..Default::default()
        });
        let runtime = open(&f, c.clone());
        let other = f.mount(DUE);
        let hook = match point {
            0 => &c.before_model,
            1 => &c.before_tool,
            2 => &c.during_policy,
            3 => &c.during_execution,
            4 => &c.during_result,
            5 => &c.after_tool,
            _ => &c.in_network,
        };
        *hook.lock().unwrap() = Some(Box::new(move || {
            super::standard_idle::future::withdraw(&other)
        }));
        assert!(run(&runtime).is_err(), "boundary {point}");
        assert!(hook.lock().unwrap().is_none());
        assert_eq!(c.calls.load(Ordering::SeqCst), usize::from(point != 0));
        assert_eq!(
            c.effects.lock().unwrap().len(),
            usize::from((3..=5).contains(&point))
        );
    }
}

#[test]
fn changed_generation_or_actor_cannot_dispatch_a_pending_call() {
    for reset in [true, false] {
        let f = seed(Some("PRIVATE check build"));
        let c = Arc::new(Consumer::default());
        let runtime = open(&f, c.clone());
        let other = f.mount(DUE);
        let store = f.store();
        *c.before_tool.lock().unwrap() = Some(Box::new(move || {
            if reset {
                super::standard_idle::future::reset(&other);
            } else {
                let root = store
                    .subject_authority_root(other.memory_space_id())
                    .unwrap()
                    .unwrap();
                let mut registry = root.registry.clone();
                let mut actor = registry
                    .subject(&other.scoped_runtime().actor_subject_id)
                    .unwrap()
                    .clone();
                actor.lifecycle_state = bm_sdk::SubjectLifecycleState::Suspended;
                registry.upsert_subject(actor).unwrap();
                store
                    .compare_exchange_subject_registry(&root, registry)
                    .unwrap();
            }
        }));
        assert!(run(&runtime).is_err());
        assert!(c.before_tool.lock().unwrap().is_none());
        assert!(c.effects.lock().unwrap().is_empty());
    }
}

#[test]
fn failure_never_dispatches_a_second_time_or_exposes_details() {
    for scenario in 0..5 {
        let f = seed(Some("PRIVATE check light"));
        let c = Arc::new(Consumer {
            deny: scenario == 0,
            bad_call: scenario == 1,
            repeat: scenario == 2,
            deny_result: scenario == 3,
            unknown: scenario == 4,
            ..Default::default()
        });
        let runtime = open(&f, c.clone());
        let err = run(&runtime).unwrap_err();
        assert!(!format!("{err:?}").contains("PRIVATE"));
        assert_eq!(c.effects.lock().unwrap().len(), usize::from(scenario >= 2));
        assert_eq!(c.calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            runtime
                .subject_attention_opportunity()
                .unwrap()
                .unwrap()
                .next_review_at(),
            Some(DUE)
        );
    }
}

#[test]
fn conflicting_revision_after_execution_is_not_replayed() {
    let f = seed(Some("PRIVATE check light"));
    let c = Arc::new(Consumer::default());
    let runtime = open(&f, c.clone());
    let other = open(&f, Arc::new(Consumer::default()));
    *c.after_answer.lock().unwrap() = Some(Box::new(move || {
        other
            .run_subject_attention_turn(
                other.subject_attention_opportunity().unwrap().unwrap(),
                PressureLevel::Normal,
            )
            .unwrap();
    }));
    assert!(run(&runtime).is_err());
    assert_eq!(c.runs.load(Ordering::SeqCst), 1);
    assert_eq!(c.calls.load(Ordering::SeqCst), 2);
    assert_eq!(c.effects.lock().unwrap().len(), 1);
    assert_eq!(
        runtime
            .subject_attention_opportunity()
            .unwrap()
            .unwrap()
            .next_review_at(),
        Some(DUE + 900)
    );
}

#[test]
fn explicit_no_tools_and_private_only_paths_remain_separate() {
    let f = seed(Some("PRIVATE check light"));
    let c = Arc::new(Consumer {
        no_tools: true,
        ..Default::default()
    });
    let runtime = open(&f, c.clone());
    let ticket = runtime.subject_attention_opportunity().unwrap().unwrap();
    assert!(runtime
        .run_subject_cognition_turn(ticket, PressureLevel::Critical)
        .is_err());
    assert_eq!(c.runs.load(Ordering::SeqCst), 0);
    run(&runtime).unwrap();
    assert_eq!(c.runs.load(Ordering::SeqCst), 1);
    assert!(c.effects.lock().unwrap().is_empty());
    assert_eq!(
        runtime
            .subject_attention_opportunity()
            .unwrap()
            .unwrap()
            .next_review_at(),
        Some(DUE + 900)
    );
    let f = seed(Some("PRIVATE check light"));
    let runtime = open(&f, c.clone());
    runtime
        .run_subject_attention_turn(
            runtime.subject_attention_opportunity().unwrap().unwrap(),
            PressureLevel::Normal,
        )
        .unwrap();
    assert_eq!(c.runs.load(Ordering::SeqCst), 1);
}

#[test]
fn swallowed_transport_denial_cannot_turn_into_an_action() {
    let f = seed(Some("PRIVATE check light"));
    let c = Arc::new(Consumer {
        swallowed_denial: true,
        ..Default::default()
    });
    let runtime = open(&f, c.clone());
    assert!(run(&runtime).is_err());
    assert!(c.effects.lock().unwrap().is_empty());
}

#[test]
fn trusted_policy_blocks_sensitive_arguments_and_skill_result_can_guide_a_later_step() {
    for sensitive in [false, true] {
        let f = seed(Some("PRIVATE check light"));
        let c = Arc::new(Consumer {
            skill: true,
            sensitive,
            ..Default::default()
        });
        let runtime = open(&f, c.clone());
        assert_eq!(run(&runtime).is_err(), sensitive);
        assert_eq!(c.effects.lock().unwrap().len(), usize::from(!sensitive));
        assert_eq!(
            c.calls.load(Ordering::SeqCst),
            if sensitive { 2 } else { 3 }
        );
    }
}

#[test]
fn maintenance_and_foreign_tickets_do_not_enter_the_driver() {
    let f = seed(Some("PRIVATE check light"));
    let c = Arc::new(Consumer::default());
    let runtime = open(&f, c.clone());
    let other = mount(&f, c.clone(), "foreign");
    let ticket = runtime.subject_attention_opportunity().unwrap().unwrap();
    assert!(other
        .run_subject_cognition_turn(ticket, PressureLevel::Normal)
        .is_err());
    assert_eq!(
        super::standard_idle::future::tick(&runtime, "{}"),
        ["PRIVATE check light"]
    );
    assert_eq!(c.runs.load(Ordering::SeqCst), 0);
    assert_eq!(c.calls.load(Ordering::SeqCst), 0);
}

struct CountingTransport(Arc<AtomicUsize>);
impl LlmHttpClient for CountingTransport {
    fn do_post(
        &mut self,
        url: &str,
        headers: &[(&str, &str)],
        body: &[u8],
    ) -> Result<(u16, bm_core::platform::ResponseBody)> {
        self.0.fetch_add(1, Ordering::SeqCst);
        support::StaticHttpClient.do_post(url, headers, body)
    }
}

#[test]
fn revoked_result_blocks_retry_and_revoked_skill_blocks_dependent_call_without_soul_change() {
    for skill in [false, true] {
        let f = seed(Some("PRIVATE check light"));
        let c = Arc::new(Consumer {
            skill,
            network: !skill,
            revoked_history: true,
            ..Default::default()
        });
        let runtime = open(&f, c.clone());
        assert!(run(&runtime).is_err());
        assert_eq!(c.effects.lock().unwrap().len(), usize::from(!skill));
        assert_eq!(c.sent.load(Ordering::SeqCst), if skill { 0 } else { 3 });
        assert_eq!(
            runtime
                .subject_attention_opportunity()
                .unwrap()
                .unwrap()
                .next_review_at(),
            Some(DUE)
        );
    }
}

#[test]
fn same_identity_remount_requires_a_new_opportunity() {
    let f = seed(Some("PRIVATE check light"));
    let c = Arc::new(Consumer::default());
    let ticket = open(&f, c.clone())
        .subject_attention_opportunity()
        .unwrap()
        .unwrap();
    let fresh = open(&f, c.clone());
    assert!(fresh
        .run_subject_cognition_turn(ticket, PressureLevel::Normal)
        .is_err());
    assert_eq!(c.runs.load(Ordering::SeqCst), 0);
    run(&fresh).unwrap();
    assert_eq!(c.runs.load(Ordering::SeqCst), 1);
}
