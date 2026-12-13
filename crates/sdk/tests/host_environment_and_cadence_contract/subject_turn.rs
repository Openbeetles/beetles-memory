//! No ingress, no IdleTick and no inspection of private storage after setup.
use super::standard_idle::future::{seed, Fixture, DUE};
use super::standard_idle::MutableClock;
use super::*;
use bm_sdk::{
    LlmClient, LlmHttpClient, LlmResponse, Message, StopReason, ToolChoicePolicy, ToolSpec,
};
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Default)]
struct Subject {
    finish: Option<(Arc<AtomicU64>, u64)>,
    initial: Option<String>,
    answer: Option<&'static str>,
    inputs: Mutex<Vec<String>>,
}

impl LlmClient for Subject {
    fn chat(
        &self,
        _: &mut dyn LlmHttpClient,
        system: &str,
        messages: &[Message],
        tools: Option<&[ToolSpec]>,
        _: ToolChoicePolicy,
    ) -> Result<LlmResponse> {
        assert!(tools.is_none());
        assert!(!system.contains("inward autonomy runtime"));
        let decision = if !messages.is_empty() {
            assert!(!system.contains("Private focus:"));
            assert!(!system.contains("private-interval"));
            "ordinary".to_owned()
        } else {
            assert!(system.contains("## Self-Authored Core"));
            assert!(!system.contains("Latest user:"));
            if let Some(reply) = self.answer {
                self.inputs.lock().unwrap().push("called".into());
                reply.to_owned()
            } else if let Some(first) = &self.initial {
                assert!(system.contains("Review state: available"));
                assert!(!system.contains("Private focus:"));
                serde_json::json!({"review":{"action":"revisit","focus":first,"after_secs":86400}})
                    .to_string()
            } else {
                assert!(system.contains("Review state: due"));
                let raw = system
                    .lines()
                    .find_map(|l| l.strip_prefix("Private focus: "))
                    .unwrap();
                let focus: String = serde_json::from_str(raw).unwrap();
                // A single rule for arbitrary durations. No fixture identity or target list.
                let delay: u64 = focus
                    .split_whitespace()
                    .find_map(|w| w.parse().ok())
                    .unwrap();
                self.inputs.lock().unwrap().push(focus);
                serde_json::json!({"review":{"action":"reschedule","after_secs":delay*3600}})
                    .to_string()
            }
        };
        if let Some((clock, end)) = &self.finish {
            clock.store(*end, Ordering::SeqCst);
        }
        Ok(LlmResponse {
            content: decision,
            stop_reason: StopReason::EndTurn,
            tool_calls: None,
        })
    }
}

fn open(fixture: &Fixture, now: u64, model: Arc<Subject>, chat: &str) -> MemoryRuntime {
    let clock = model.finish.as_ref().map_or_else(
        || support::fixed_clock(now),
        |(clock, _)| Arc::new(MutableClock(clock.clone())) as Arc<dyn bm_sdk::MemoryClock>,
    );
    let mut cap = MemoryCapabilityPolicy::strict_profile();
    cap.maintenance_enabled = true;
    MemoryRuntime::builder()
        .identity(MemoryIdentity::new("idle-agent", "idle-owner").unwrap())
        .scope(MemoryScope::new("local", chat).unwrap())
        .store(fixture.store())
        .clock(clock)
        .llm(model)
        .subject_model_transport(|| Ok(Box::new(support::StaticHttpClient)))
        .capability_policy(cap)
        .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
        .build()
        .unwrap()
}

#[test]
fn mounted_subject_can_decide_and_reconsider_without_an_incoming_turn() {
    let consumer = Arc::new(Subject::default());
    let chat = "idle-contract";
    let due = DUE + 86400;
    for (concern, hours) in [
        ("private-interval: observe the seedling after 2 hours", 2),
        ("private-interval: revisit the build after 5 hours", 5),
    ] {
        let fixture = seed(None);
        let writer = Arc::new(Subject {
            initial: Some(concern.into()),
            ..Default::default()
        });
        let runtime = open(&fixture, DUE, writer, chat);
        let opportunity = runtime.subject_attention_opportunity().unwrap().unwrap();
        assert_eq!(opportunity.next_review_at(), None);
        let mut http = support::StaticHttpClient;
        runtime
            .run_subject_attention_turn(opportunity, PressureLevel::Normal)
            .unwrap();
        assert_eq!(
            runtime
                .subject_attention_opportunity()
                .unwrap()
                .unwrap()
                .next_review_at(),
            Some(due)
        );
        drop(runtime);
        let early = open(&fixture, due - 1, consumer.clone(), chat);
        let ticket = early.subject_attention_opportunity().unwrap().unwrap();
        assert!(early
            .run_subject_attention_turn(ticket, PressureLevel::Normal)
            .is_err());
        let ticket = early.subject_attention_opportunity().unwrap().unwrap();
        drop(early);
        let other = open(&fixture, due, consumer.clone(), "unrelated");
        assert!(other
            .run_subject_attention_turn(ticket, PressureLevel::Normal)
            .is_err());
        drop(other);
        let runtime = open(&fixture, due, consumer.clone(), chat);
        let ticket = || runtime.subject_attention_opportunity().unwrap().unwrap();
        assert!(runtime
            .run_subject_attention_turn(ticket(), PressureLevel::Critical)
            .is_err());
        assert!(consumer.inputs.lock().unwrap().is_empty());
        let stale = ticket();
        runtime
            .run_subject_attention_turn(ticket(), PressureLevel::Normal)
            .unwrap();
        assert!(runtime
            .run_subject_attention_turn(stale, PressureLevel::Normal)
            .is_err());
        assert_eq!(
            std::mem::take(&mut *consumer.inputs.lock().unwrap()),
            [concern]
        );
        assert_eq!(ticket().next_review_at(), Some(due + hours * 3600));
        // The very same consumer can receive a public reply projection without private text.
        let system = project_system_block(&runtime);
        let response = consumer
            .chat(
                &mut http,
                &system,
                &[Message {
                    role: "user".into(),
                    content: "今天状态如何？".into(),
                }],
                None,
                ToolChoicePolicy::Auto,
            )
            .unwrap();
        assert_eq!(response.content, "ordinary");
    }
}

#[test]
fn completed_quiet_defers_the_same_concern_but_a_broken_call_does_not() {
    let fixture = seed(Some("private-interval: examine after 4 hours"));
    let chat = "idle-contract";
    for reply in [
        "",
        "null",
        "partial private-interval",
        r#"{"review":null}"#,
        "[]",
        r#"{"other":true}"#,
    ] {
        let model = Arc::new(Subject {
            answer: Some(reply),
            ..Default::default()
        });
        let runtime = open(&fixture, DUE, model.clone(), chat);
        let ticket = runtime.subject_attention_opportunity().unwrap().unwrap();
        assert_eq!(ticket.next_review_at(), Some(DUE));
        let error = runtime
            .run_subject_attention_turn(ticket, PressureLevel::Normal)
            .unwrap_err();
        assert!(!error.to_string().contains("private-interval"));
        assert_eq!(model.inputs.lock().unwrap().len(), 1);
    }
    let quiet = Arc::new(Subject {
        answer: Some("{}"),
        ..Default::default()
    });
    let runtime = open(&fixture, DUE, quiet.clone(), chat);
    let ticket = || runtime.subject_attention_opportunity().unwrap().unwrap();
    let old = ticket();
    runtime
        .run_subject_attention_turn(ticket(), PressureLevel::Normal)
        .unwrap();
    assert_eq!(ticket().next_review_at(), Some(DUE + 900));
    assert!(runtime
        .run_subject_attention_turn(old, PressureLevel::Normal)
        .is_err());
    assert_eq!(quiet.inputs.lock().unwrap().len(), 1);
    drop(runtime);
    let reader = Arc::new(Subject::default());
    let runtime = open(&fixture, DUE + 900, reader.clone(), chat);
    runtime
        .run_subject_attention_turn(
            runtime.subject_attention_opportunity().unwrap().unwrap(),
            PressureLevel::Normal,
        )
        .unwrap();
    assert_eq!(
        *reader.inputs.lock().unwrap(),
        ["private-interval: examine after 4 hours"]
    );
}

#[test]
fn withdrawal_invalidates_an_already_issued_opportunity_before_disclosure() {
    let fixture = seed(Some("private-interval: examine after 4 hours"));
    let model = Arc::new(Subject::default());
    let runtime = open(&fixture, DUE, model.clone(), "idle-contract");
    let ticket = runtime.subject_attention_opportunity().unwrap().unwrap();
    assert_eq!(ticket.next_review_at(), Some(DUE));
    runtime
        .request_transcript_lifecycle(bm_sdk::MemoryTranscriptLifecycleRequest {
            memory_space_id: runtime.memory_space_id().into(),
            channel_id: "local".into(),
            conversation_id: "idle-contract".into(),
            turn_id: Some(format!("{}-turn-2", runtime.subject_id())),
            transition: bm_sdk::TranscriptLifecycleTransition::Mask,
            reason: "withdraw before inference".into(),
        })
        .unwrap();
    assert!(runtime
        .run_subject_attention_turn(ticket, PressureLevel::Normal)
        .is_err());
    assert!(model.inputs.lock().unwrap().is_empty());
}

fn delayed(fixture: &Fixture, end: u64, answer: &'static str) -> Result<()> {
    let model = Arc::new(Subject {
        finish: Some((Arc::new(AtomicU64::new(DUE)), end)),
        answer: Some(answer),
        ..Default::default()
    });
    let runtime = open(fixture, DUE, model, "idle-contract");
    runtime.run_subject_attention_turn(
        runtime.subject_attention_opportunity()?.unwrap(),
        PressureLevel::Normal,
    )
}

pub(super) fn review_at(fixture: &Fixture, now: u64) -> Option<u64> {
    open(fixture, now, Arc::new(Subject::default()), "idle-contract")
        .subject_attention_opportunity()
        .unwrap()
        .unwrap()
        .next_review_at()
}

#[test]
fn decision_time_slow_hold_preserves_a_full_interval() {
    let fixture = seed(Some("private-interval: examine after 4 hours"));
    delayed(&fixture, DUE + 901, "{}").unwrap();
    assert_eq!(review_at(&fixture, DUE + 901), Some(DUE + 1801));
}

#[test]
fn decision_time_slow_creation_and_reschedule_start_at_completion() {
    for (prior, reply) in [
        (
            None,
            r#"{"review":{"action":"revisit","focus":"watch the new leaf","after_secs":1}}"#,
        ),
        (
            Some("watch the new leaf"),
            r#"{"review":{"action":"reschedule","after_secs":1}}"#,
        ),
    ] {
        let fixture = seed(prior);
        delayed(&fixture, DUE + 901, reply).unwrap();
        assert_eq!(review_at(&fixture, DUE + 901), Some(DUE + 902));
    }
}

#[test]
fn decision_time_bad_clock_preserves_retry_after_reopen() {
    let fixture = seed(Some("watch the new leaf"));
    for end in [0, DUE - 1, u64::MAX - 1] {
        assert!(delayed(&fixture, end, "{}").is_err());
        assert_eq!(review_at(&fixture, DUE), Some(DUE));
    }
    assert!(delayed(&fixture, DUE - 1, r#"{"review":{"action":"release"}}"#).is_err());
    assert_eq!(review_at(&fixture, DUE), Some(DUE));
    delayed(&fixture, DUE + 2, "{}").unwrap();
    assert_eq!(review_at(&fixture, DUE + 2), Some(DUE + 902));
}
