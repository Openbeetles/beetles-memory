//! The trusted driver owns the simulated body and its explicit content grant.
//! No private prompt or free-form response is sent to that body.
use super::*;
use bm_sdk::SubjectToolResultKind;

#[derive(Default)]
struct Body {
    revisions: Mutex<Vec<Option<[u8; 32]>>>,
    approvals: Mutex<Vec<(String, String)>>,
    effects: Mutex<Vec<([u8; 32], String, String)>>,
    checks: AtomicUsize,
    steps: AtomicUsize,
    deny_on: usize,
    scenario: Scenario,
    approval: Hook,
}

#[derive(Default, PartialEq)]
enum Scenario {
    #[default]
    Normal,
    Quiet,
    Leak,
    Redirect,
    Large,
    RetainTransient,
    Unknown,
}

impl LlmClient for Body {
    fn chat(
        &self,
        _: &mut dyn LlmHttpClient,
        system: &str,
        history: &[Message],
        tools: Option<&[ToolSpec]>,
        _: ToolChoicePolicy,
    ) -> Result<LlmResponse> {
        self.steps.fetch_add(1, Ordering::SeqCst);
        let size = system.chars().count()
            + history
                .iter()
                .map(|m| m.content.chars().count())
                .sum::<usize>()
            + tools
                .unwrap_or_default()
                .iter()
                .map(|t| {
                    t.name.chars().count()
                        + t.description.chars().count()
                        + t.parameters_json.chars().count()
                })
                .sum::<usize>();
        assert!(
            size <= 4096,
            "actual synthetic prompt exceeds 4096 characters"
        );
        assert!(!history.iter().any(|m| m.role == "user"));
        let mut answer = LlmResponse {
            content: "{}".into(),
            stop_reason: StopReason::EndTurn,
            tool_calls: None,
        };
        if self.scenario == Scenario::Quiet {
            return Ok(answer);
        }
        let n = history.len() / 2;
        if n == 5 {
            if self.scenario == Scenario::RetainTransient {
                answer.content=r#"{"review":{"action":"revisit","focus":"persist the temporary reading","after_secs":900}}"#.into();
            }
            return Ok(answer);
        }
        let name = &tools.unwrap()[0].name;
        let input = if name == "express" {
            let previous: serde_json::Value =
                serde_json::from_str(&history.last().unwrap().content).unwrap();
            let target = if self.scenario == Scenario::Redirect {
                "other"
            } else {
                "current"
            };
            let message = if self.scenario == Scenario::Leak {
                system
                    .lines()
                    .find(|s| s.starts_with("Private focus:"))
                    .unwrap()
                    .to_string()
            } else {
                format!("{} is available.", previous["result"].as_str().unwrap())
            };
            serde_json::json!({"to":target,"body":message}).to_string()
        } else {
            "{}".into()
        };
        answer.stop_reason = StopReason::ToolUse;
        answer.tool_calls = Some(vec![ToolCall {
            id: format!("step-{n}"),
            name: name.clone(),
            input,
        }]);
        Ok(answer)
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Expression {
    to: String,
    body: String,
}

impl SubjectCognition for Body {
    fn authorize(&self, scope: &SubjectCognitionScope<'_>, b: Boundary<'_>) -> Result<()> {
        assert_eq!(scope.actor, scope.subject);
        if let Boundary::Tool { call, .. } = b {
            let count = self.checks.fetch_add(1, Ordering::SeqCst) + 1;
            if self.deny_on == count {
                return Err(Error::config("test", "revoked"));
            }
            if call.name == "express" {
                let e: Expression = serde_json::from_str(&call.input).unwrap();
                if !self.approvals.lock().unwrap().contains(&(e.to, e.body)) {
                    return Err(Error::config("test", "content or recipient not approved"));
                }
            } else {
                assert_eq!(call.input, "{}");
            }
        }
        if let Boundary::Result { kind, .. } = b {
            assert!(matches!(
                kind,
                SubjectToolResultKind::Control | SubjectToolResultKind::Ephemeral
            ));
        }
        Ok(())
    }
    fn run(&self, turn: &mut SubjectCognitionTurn<'_>) -> Result<()> {
        let id = turn.scope().attention_revision_id;
        self.revisions.lock().unwrap().push(id);
        for n in 0..5 {
            let spec = ToolSpec {
                name: if n == 4 { "express" } else { "catalog" }.into(),
                description: "available capability".into(),
                parameters_json: r#"{"type":"object"}"#.into(),
            };
            if turn.chat(&[spec])? == Step::Finished {
                return Ok(());
            }
            turn.with_tool(|call, guard| {
                if n == 0 {
                    fire(&self.approval);
                }
                if guard.check().is_err() {
                    // A driver cannot swallow the refusal and continue.
                    assert!(guard.check().is_err());
                    return Ok(SubjectToolResult::Control("ignored".into()));
                }
                guard.check()?;
                if call.name == "express" {
                    let e: Expression = serde_json::from_str(&call.input).unwrap();
                    let effect = (id.unwrap(), e.to, e.body);
                    let mut ledger = self.effects.lock().unwrap();
                    if !ledger.contains(&effect) {
                        ledger.push(effect);
                    }
                    if self.scenario == Scenario::Unknown {
                        return Err(Error::config("test", "no receipt"));
                    }
                    return Ok(SubjectToolResult::Control("accepted".into()));
                }
                match self.scenario {
                    Scenario::Large => Ok(SubjectToolResult::Control("x".repeat(100_000))),
                    Scenario::RetainTransient => Ok(SubjectToolResult::Ephemeral("Weather".into())),
                    _ => Ok(SubjectToolResult::Control("Weather".into())),
                }
            })?;
        }
        assert_eq!(turn.chat(&[])?, Step::Finished);
        Ok(())
    }
}

fn attempt(f: &Fixture, body: Arc<Body>, time: u64) -> Result<()> {
    let mut cap = MemoryCapabilityPolicy::strict_profile();
    cap.maintenance_enabled = true;
    let rt = MemoryRuntime::builder()
        .identity(MemoryIdentity::new("idle-agent", "idle-owner")?)
        .scope(MemoryScope::new("local", "idle-contract")?)
        .store(f.store())
        .clock(support::fixed_clock(time))
        .llm(body.clone())
        .subject_cognition(body)
        .subject_model_transport(|| Ok(Box::new(support::StaticHttpClient)))
        .capability_policy(cap)
        .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
        .build()?;
    run(&rt)
}
fn approved(scenario: Scenario) -> Arc<Body> {
    Arc::new(Body {
        scenario,
        approvals: Mutex::new(vec![("current".into(), "Weather is available.".into())]),
        ..Default::default()
    })
}

#[test]
fn overlapping_drivers_and_unrelated_maintenance_keep_one_operation_identity() {
    let f = Arc::new(seed(Some("PRIVATE check light")));
    let body = approved(Scenario::Unknown);
    let nested = body.clone();
    let other = f.clone();
    *body.approval.lock().unwrap() = Some(Box::new(move || {
        assert!(attempt(&other, nested, DUE).is_err());
    }));
    assert!(attempt(&f, body.clone(), DUE).is_err());
    assert_eq!(body.steps.load(Ordering::SeqCst), 10);
    let unrelated = f.scoped(
        DUE,
        "other-chat",
        &bm_sdk::default_agent_subject_id("idle-agent"),
    );
    assert!(super::super::standard_idle::future::tick(&unrelated, "{}").is_empty());
    drop(unrelated);
    assert!(attempt(&f, body.clone(), DUE + 900).is_err());
    assert_eq!(body.steps.load(Ordering::SeqCst), 15);
    let ids = body.revisions.lock().unwrap();
    assert_eq!(ids.len(), 3);
    assert!(ids[0].is_some() && ids.iter().all(|id| id == &ids[0]));
    assert_eq!(body.effects.lock().unwrap().len(), 1);
}

#[test]
fn same_revision_reopens_for_reconciliation_and_effective_hold_rotates_it() {
    let f = seed(Some("PRIVATE check light"));
    let body = approved(Scenario::Unknown);
    for _ in 0..2 {
        assert!(attempt(&f, body.clone(), DUE).is_err());
    }
    assert_eq!(body.effects.lock().unwrap().len(), 1);
    let old = body.revisions.lock().unwrap().clone();
    assert!(old[0].is_some());
    assert_eq!(old[0], old[1]);
    let quiet = approved(Scenario::Quiet);
    attempt(&f, quiet.clone(), DUE).unwrap();
    attempt(&f, quiet.clone(), DUE + 900).unwrap();
    let ids = quiet.revisions.lock().unwrap();
    assert_eq!(ids[0], old[0]);
    assert!(ids[1].is_some() && ids[1] != ids[0]);
    let empty = seed(None);
    let blank = approved(Scenario::Quiet);
    attempt(&empty, blank.clone(), DUE).unwrap();
    assert_eq!(blank.revisions.lock().unwrap().as_slice(), &[None]);
}

#[test]
fn same_context_can_express_after_four_reads_but_never_leak_redirect_or_persist_ephemeral() {
    for scenario in [
        Scenario::Normal,
        Scenario::Leak,
        Scenario::Redirect,
        Scenario::Large,
        Scenario::RetainTransient,
    ] {
        let f = seed(Some("PRIVATE check light"));
        let body = approved(scenario);
        let result = attempt(&f, body.clone(), DUE);
        let ok = body.scenario == Scenario::Normal;
        assert_eq!(result.is_ok(), ok, "{result:?}");
        let executed = ok || body.scenario == Scenario::RetainTransient;
        assert_eq!(body.effects.lock().unwrap().len(), usize::from(executed));
        if ok {
            assert_eq!(body.steps.load(Ordering::SeqCst), 6);
        }
        assert_eq!(
            super::super::subject_turn::review_at(&f, DUE),
            Some(if ok { DUE + 900 } else { DUE })
        );
    }
}

#[test]
fn approval_denial_is_sticky_and_concurrent_change_blocks_old_dispatch() {
    for deny_on in [2, 0] {
        let f = seed(Some("PRIVATE check light"));
        let body = Arc::new(Body {
            deny_on,
            ..Default::default()
        });
        if deny_on == 0 {
            let other = open(&f, Arc::new(Consumer::default()));
            *body.approval.lock().unwrap() = Some(Box::new(move || run(&other).unwrap()));
        }
        assert!(attempt(&f, body.clone(), DUE).is_err());
        assert!(body.effects.lock().unwrap().is_empty());
        assert_eq!(body.steps.load(Ordering::SeqCst), 1);
    }
}
