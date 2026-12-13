use super::*;

fn end(content: &str) -> LlmResponse {
    LlmResponse {
        content: content.to_owned(),
        stop_reason: StopReason::EndTurn,
        tool_calls: None,
    }
}

#[test]
fn malformed_review_cannot_replace_or_clear_a_private_focus() {
    let context = AutonomyReviewContext::Due("continue");
    let choice = |response: LlmResponse| {
        context
            .decision(&response, 100)
            .and_then(|decision| decision.review)
    };
    for raw in [
        "",
        "null",
        "{}",
        r#"{"review":null}"#,
        r#"{"review":{}}"#,
        r#"{"review":"release"}"#,
        r#"{"review":{"action":"release","text":"private"}}"#,
        r#"{"review":{"action":"release"},"authority":true}"#,
        r#"{"review":{"action":"release"},"review":{"action":"release"}}"#,
        r#"{"review":{"action":"revisit","focus":"reason","action":"release","after_secs":45}}"#,
        r#"{"review":{"action":"revisit","focus":"a","focus":"b","after_secs":45}}"#,
        r#"{"review":{"action":"revisit","after_secs":45}}"#,
        r#"{"review":{"action":"revisit","focus":"x","after_secs":"42"}}"#,
        r#"{"review":{"action":"revisit","focus":"x","after_secs":0}}"#,
        r#"{"review":{"action":"revisit","focus":"x","after_secs":18446744073709551615}}"#,
        r#"{"review":{"action":"reschedule","after_secs":0}}"#,
        r#"{"review":{"action":"reschedule","after_secs":1,"focus":"override"}}"#,
        r#"{"review":{"action":"reschedule","after_secs":1,"revision":42}}"#,
        r#"{"review":{"action":"release"}} trailing"#,
        r#"prefix {"review":{"action":"release"}}"#,
    ] {
        assert_eq!(choice(end(raw)), None, "accepted malformed response: {raw}");
    }
    let valid = r#"{"review":{"action":"release"}}"#;
    for reason in [
        StopReason::Other,
        StopReason::MaxTokens,
        StopReason::ToolUse,
    ] {
        let mut response = end(valid);
        response.stop_reason = reason;
        assert_eq!(choice(response), None);
    }
    let mut with_tools = end(valid);
    with_tools.tool_calls = Some(vec![crate::llm::ToolCall {
        id: "1".into(),
        name: "unused".into(),
        input: "{}".into(),
    }]);
    assert_eq!(choice(with_tools), None);
    assert_eq!(choice(end(valid)), Some(AutonomyReviewChoice::Release {}));
}

#[test]
fn focus_is_bounded_and_quoted_as_private_data() {
    use AutonomyReviewContext::*;
    let limit = memory_policy(MemoryProfile::Embedded)
        .self_runtime
        .grounding_max_len;
    for text in [
        "茶".repeat(180),
        "\"".repeat(90),
        r#"one "quoted" concern"#.into(),
    ] {
        let context = Due(&text);
        context.validate().unwrap();
        let mut input = String::new();
        context.append_to(&mut input).unwrap();
        assert!(input.lines().all(|line| line.chars().count() <= limit));
        let raw = input
            .lines()
            .find_map(|line| line.strip_prefix("Private focus: "))
            .unwrap();
        assert_eq!(serde_json::from_str::<String>(raw).unwrap(), text);
        let choice = AutonomyReviewChoice::Revisit {
            focus: text.clone(),
            after_secs: 10,
        };
        assert!(!format!("{choice:?}").contains(&text));
    }
    for text in [
        "",
        " ",
        " x",
        "x ",
        "one\ntwo",
        "one\rtwo",
        "one\u{2028}two",
        "one\u{2029}two",
        "api_key=private_token",
        &"茶".repeat(181),
        &"\\".repeat(91),
    ] {
        assert!(Scheduled(text).validate().is_err());
        let choice = AutonomyReviewChoice::Revisit {
            focus: text.into(),
            after_secs: 10,
        };
        assert!(!Available.allows(&choice, 10));
    }
    assert!(!Available.allows(&AutonomyReviewChoice::Release {}, 10));
    assert!(!Available.allows(&AutonomyReviewChoice::Reschedule { after_secs: 60 }, 10));
}

#[derive(Default)]
struct ChoiceModel {
    calls: AtomicUsize,
    reviews: AtomicUsize,
}

impl LlmClient for ChoiceModel {
    fn chat(
        &self,
        _: &mut dyn LlmHttpClient,
        system: &str,
        messages: &[Message],
        _: Option<&[crate::llm::ToolSpec]>,
        _: ToolChoicePolicy,
    ) -> BeetleResult<LlmResponse> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let input = &messages[0].content;
        if system != SELF_RUNTIME_SYSTEM_PROMPT {
            assert!(!input.contains("Review state:"));
            assert!(!input.contains("PRIVATE_FOCUS"));
            return Ok(end("{}"));
        }
        self.reviews.fetch_add(1, Ordering::SeqCst);
        let state = input
            .lines()
            .find_map(|line| line.strip_prefix("Review state: "));
        let focus = input
            .lines()
            .find_map(|line| line.strip_prefix("Private focus: "));
        Ok(end(match (state, focus) {
            (Some("available"), None) => {
                r#"{"review":{"action":"revisit","focus":"private interest","after_secs":600}}"#
            }
            (Some("scheduled"), Some(r#""PRIVATE_FOCUS""#)) => {
                r#"{"review":{"action":"reschedule","after_secs":90}}"#
            }
            (Some("due"), Some(r#""PRIVATE_FOCUS""#)) => r#"{"review":{"action":"release"}}"#,
            (None, None) => {
                r#"{"review":{"action":"revisit","focus":"disallowed","after_secs":600}}"#
            }
            _ => panic!("unexpected or incomplete review prompt"),
        }))
    }
}

fn plan(
    trigger: SelfRuntimeTrigger,
    context: Option<AutonomyReviewContext<'_>>,
    model: &ChoiceModel,
) -> BeetleResult<Option<AutonomyReviewChoice>> {
    let stores = PlanningWriteSpy::default();
    let payload = SelfRuntimeJobPayload {
        user_local_time: None,
        trigger,
        source_channel: "test".into(),
        user_content: if trigger == SelfRuntimeTrigger::PostReply {
            "normal turn".to_owned()
        } else {
            String::new()
        },
        reply_content: String::new(),
        tool_calls: 0,
        external_content_used: false,
        now_secs: 100,
    };
    let plan = plan_self_runtime_with_review_state(
        "review-op",
        SelfRuntimeInitialPlanningStateV1 {
            owner_subject_id: "agent:test".into(),
            planned_effects: Vec::new(),
        },
        &mut PlanningNullHttp,
        model,
        planning_test_context(&stores),
        "chat-1",
        &payload,
        context,
    )?;
    assert_eq!(stores.writes.load(Ordering::SeqCst), 0);
    Ok(plan.outcome.decision.and_then(|d| d.review))
}

#[test]
fn ordinary_turn_and_due_idle_share_the_same_private_review_without_extra_calls() {
    use AutonomyReviewChoice::*;
    use AutonomyReviewContext::*;
    use SelfRuntimeTrigger::*;
    for trigger in [PostReply, IdleTick] {
        let baseline = ChoiceModel::default();
        assert_eq!(plan(trigger, None, &baseline).unwrap(), None);
        assert_eq!(baseline.reviews.load(Ordering::SeqCst), 1);
        for (context, expected) in [
            (
                Available,
                Some(Revisit {
                    focus: "private interest".to_owned(),
                    after_secs: 600,
                }),
            ),
            (
                Scheduled("PRIVATE_FOCUS"),
                (trigger == PostReply).then_some(Reschedule { after_secs: 90 }),
            ),
            (Due("PRIVATE_FOCUS"), Some(Release {})),
        ] {
            let model = ChoiceModel::default();
            assert_eq!(plan(trigger, Some(context), &model).unwrap(), expected);
            assert_eq!(model.reviews.load(Ordering::SeqCst), 1);
            assert_eq!(
                model.calls.load(Ordering::SeqCst),
                baseline.calls.load(Ordering::SeqCst)
            );
        }
    }
    let model = ChoiceModel::default();
    assert!(plan(IdleTick, Some(Due("")), &model).is_err());
    assert_eq!(model.calls.load(Ordering::SeqCst), 0);
    assert_eq!(
        plan(OperatorRequested, Some(Due("PRIVATE_FOCUS")), &model).unwrap(),
        None
    );
}

#[test]
fn idle_review_rejects_a_user_turn_disguised_as_idle_before_dispatch() {
    let model = ChoiceModel::default();
    let stores = PlanningWriteSpy::default();
    for context in [
        AutonomyReviewContext::Available,
        AutonomyReviewContext::Scheduled("future"),
        AutonomyReviewContext::Due("ready"),
    ] {
        let result = plan_self_runtime_with_review_state(
            "review-op",
            SelfRuntimeInitialPlanningStateV1 {
                owner_subject_id: "agent:test".into(),
                planned_effects: Vec::new(),
            },
            &mut PlanningNullHttp,
            &model,
            planning_test_context(&stores),
            "chat-1",
            &SelfRuntimeJobPayload {
                user_local_time: None,
                trigger: SelfRuntimeTrigger::IdleTick,
                source_channel: "test".into(),
                user_content: "not an idle event".into(),
                reply_content: String::new(),
                tool_calls: 0,
                external_content_used: false,
                now_secs: 100,
            },
            Some(context),
        );
        assert!(result.is_err());
    }
    assert_eq!(model.calls.load(Ordering::SeqCst), 0);
}
