use super::*;
#[path = "three_routes/expression.rs"]
mod expression;
use bm_core::memory::{
    AUTONOMY_STRATEGY_SYSTEM_PROMPT, PRIVATE_GARDEN_GOVERNANCE_SYSTEM_PROMPT,
    SELF_RUNTIME_SYSTEM_PROMPT,
};
use expression::*;
use serde_json::json;
use std::sync::Mutex;

const NOW: u64 = 1_800_000_000;
const DAY: u64 = 86400;
const AGENT: &str = "growing-persona";
const CHAT: &str = "learning-chat-growing-persona";
const FIRST: &str = "Private diary: a timely question prevented a missed check";
const SECOND: &str = "Private diary: an interruption broke a thoughtful pause";
const THIRD: &str = "Private diary: details helped explain the reasoning";
const DETAIL: &str = "prioritize transparent evidence";
const EXPLAIN: &str = "privately reconsider offering supporting details";
const DUE: u64 = NOW + 54000 + DAY;
const ASK: &str = "prioritize timely verification";
const WAIT: &str = "prioritize uninterrupted work";
const OFFER: &str = "privately reconsider offering a check";
const HOLD: &str = "privately reconsider keeping quiet";
const TASK: &str = "Please list the items on the desk in their current order.";

struct Db {
    root: std::path::PathBuf,
    host: Arc<Host>,
}
impl Drop for Db {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.root).unwrap()
    }
}

impl Db {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "bm-routes-{}-{}",
            std::process::id(),
            TEMP.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir(&root).unwrap();
        Self {
            root,
            host: Arc::new(Host::default()),
        }
    }
    fn mount(
        &self,
        at: u64,
        subject: &str,
        channel: &str,
        chat: &str,
        reader: Arc<dyn LlmClient>,
    ) -> Arc<MemoryRuntime> {
        let store = support::open_memory_store(
            StoreBackendConfig::sqlite(
                self.root.join("memory.sqlite"),
                support::host_test_profile(),
            )
            .unwrap(),
        )
        .unwrap();
        let mut cap = MemoryCapabilityPolicy::strict_profile();
        cap.maintenance_enabled = true;
        let mut registry =
            SubjectRegistry::single_agent_default("persona-learning-owner", AGENT).unwrap();
        registry
            .upsert_subject(SubjectDescriptor::agent_persona("sibling", "Sibling"))
            .unwrap();
        let builder = MemoryRuntime::builder()
            .identity(MemoryIdentity::new(AGENT, "persona-learning-owner").unwrap())
            .scope(MemoryScope::new(channel, chat).unwrap())
            .subject_registry(registry)
            .subject_id(subject)
            .store(store)
            .clock(support::fixed_clock(at))
            .user_local_time_provider(Arc::new(UnavailableUserLocalTimeProvider))
            .capability_policy(cap)
            .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary());
        let builder = builder
            .llm(reader)
            .subject_cognition(self.host.clone())
            .subject_model_transport(|| Ok(Box::new(support::StaticHttpClient)));
        Arc::new(builder.build().unwrap())
    }
    fn open(&self, at: u64) -> Arc<MemoryRuntime> {
        self.mount(
            at,
            &default_agent_subject_id(AGENT),
            "sdk.direct",
            CHAT,
            Arc::new(Reader::default()),
        )
    }
}

// Only this producer can introduce the differing experience.
struct Producer<'a> {
    entry: Option<&'a str>,
    consumer: &'a Consumer,
}
#[derive(Default)]
struct Consumer {
    modes: Mutex<Vec<String>>,
    focus: Mutex<Vec<String>>,
}

impl LlmClient for Producer<'_> {
    fn chat(
        &self,
        http: &mut dyn LlmHttpClient,
        system: &str,
        messages: &[Message],
        tools: Option<&[ToolSpec]>,
        policy: ToolChoicePolicy,
    ) -> Result<LlmResponse> {
        if system == PRIVATE_GARDEN_GOVERNANCE_SYSTEM_PROMPT {
            let content = self
                .entry
                .map(|entry| json!({"writes":[{"path":"diary/experience","content":entry}]}))
                .unwrap_or_default()
                .to_string();
            return Ok(answer(content));
        }
        self.consumer.chat(http, system, messages, tools, policy)
    }
}
fn answer(content: String) -> LlmResponse {
    LlmResponse {
        content,
        stop_reason: StopReason::EndTurn,
        tool_calls: None,
    }
}
impl LlmClient for Consumer {
    fn chat(
        &self,
        _: &mut dyn LlmHttpClient,
        system: &str,
        messages: &[Message],
        _: Option<&[ToolSpec]>,
        _: ToolChoicePolicy,
    ) -> Result<LlmResponse> {
        let content = if system == AUTONOMY_STRATEGY_SYSTEM_PROMPT {
            let mut rows = messages[0]
                .content
                .lines()
                .filter_map(|line| serde_json::from_str::<(String, String)>(line).ok());
            let mode = match rows.next() {
                Some((role, entry)) => {
                    assert_eq!(role, "diary");
                    assert!(rows.next().is_none());
                    match entry.as_str() {
                        FIRST => ASK,
                        SECOND => WAIT,
                        THIRD => DETAIL,
                        _ => panic!("unexpected experience"),
                    }
                }
                None => "routine",
            };
            self.modes.lock().unwrap().push(mode.into());
            json!({"current_mode":mode,"idle_enabled":true,"idle_interval_secs":900}).to_string()
        } else if system == SELF_RUNTIME_SYSTEM_PROMPT {
            let mode = messages[0]
                .content
                .lines()
                .find_map(|l| l.strip_prefix("Current mode: "));
            let focus = match mode {
                Some(ASK) => Some(OFFER),
                Some(WAIT) => Some(HOLD),
                Some(DETAIL) => Some(EXPLAIN),
                _ => None,
            };
            if let Some(focus) = focus {
                self.focus.lock().unwrap().push(focus.into());
                json!({"review":{"action":"revisit","focus":focus,"after_secs":DAY}}).to_string()
            } else {
                "{}".into()
            }
        } else if system.contains("persona interpretation") {
            r#"{"decision":"operational_only"}"#.into()
        } else {
            "[]".into()
        };
        Ok(answer(content))
    }
}

struct Execution<'a>(&'a dyn LlmClient);
impl GovernanceExecutionPort for Execution<'_> {
    fn execute(
        &mut self,
        envelope: &AuthorizedGovernanceEnvelope,
        binding: &ImmutableGovernanceExecutionBinding,
        egress: &GovernanceEgressAuthority,
        operation: &mut dyn GovernanceExecutionOperation,
    ) -> std::result::Result<(), GovernanceExecutionPortFailure> {
        assert_eq!(binding.spec.model_id, "synthetic");
        assert_eq!(binding.spec.model_id, envelope.model_id);
        egress
            .revalidate_before_egress()
            .map_err(GovernanceExecutionPortFailure::Other)?;
        operation
            .run(&mut support::StaticHttpClient, self.0)
            .map_err(GovernanceExecutionPortFailure::Other)
    }
}

fn learn(runtime: &Arc<MemoryRuntime>, id: &str, entry: Option<&str>, consumer: &Consumer) {
    let mut req = projection_request(MemoryRecallTemporalOperation::Current);
    req.binding = ProceduralProjectionBindingV1::Turn { turn_id: id.into() };
    req.user_query = TASK.into();
    let output = runtime.project(req).unwrap();
    runtime
        .finalize_turn(signed_exchange(
            runtime,
            id,
            &output,
            TASK,
            "A notebook and a pen.",
        ))
        .unwrap();
    let engine = MemoryLearningEngine::attach(runtime.clone()).unwrap();
    let cycle = engine
        .run_due_cycle(
            MemoryLearningCycleRequest {
                lease_owner: "routes".into(),
                lease_duration_secs: 60,
            },
            &mut Execution(&Producer { entry, consumer }),
        )
        .unwrap();
    let MemoryLearningCycleOutcome::Completed(report) = *cycle.outcome else {
        panic!("governance did not complete")
    };
    assert!(report.job.receipt.is_some());
}

fn private(runtime: &MemoryRuntime) {
    let output = turn(runtime, TASK);
    for text in [
        FIRST, SECOND, THIRD, OFFER, HOLD, EXPLAIN, AFTER, ASK, WAIT, DETAIL,
    ] {
        assert!(!output
            .provider_payload()
            .system_memory_block()
            .contains(text));
        assert!(output
            .provider_payload()
            .recent_messages()
            .iter()
            .all(|m| !m.content.contains(text)));
        assert!(!output.report().operator_projection().contains(text));
        assert!(!output.report().ui_api_projection().contains(text));
        assert!(!output.report().gateway_audit().block.contains(text));
        assert!(!output.report().shared_fact_projection().contains(text));
    }
}

fn withdraw(runtime: &MemoryRuntime) {
    runtime
        .request_transcript_lifecycle(MemoryTranscriptLifecycleRequest {
            memory_space_id: runtime.memory_space_id().into(),
            channel_id: runtime.scope().channel.clone(),
            conversation_id: runtime.scope().chat_id.clone(),
            turn_id: Some("experience".into()),
            transition: TranscriptLifecycleTransition::DeleteRaw,
            reason: "withdraw_observation_source".into(),
        })
        .unwrap();
}

#[test]
fn timely_check_becomes_a_concrete_offer_then_no_repeat() {
    trace(Some(FIRST), None, ASK, Some(OFFER), Some(ASK_TEXT), false)
}
#[test]
fn uninterrupted_work_becomes_deliberate_release() {
    trace(Some(SECOND), None, WAIT, Some(HOLD), None, false)
}
#[test]
fn another_priority_changes_the_actual_words() {
    trace(
        Some(THIRD),
        None,
        DETAIL,
        Some(EXPLAIN),
        Some(DETAIL_TEXT),
        false,
    )
}
#[test]
fn blank_diary_never_creates_a_due_turn() {
    trace(None, None, "routine", None, None, false)
}
#[test]
fn governed_rewrite_reverses_the_earlier_choice() {
    trace(Some(FIRST), Some(SECOND), WAIT, Some(HOLD), None, false)
}
#[test]
fn deleting_the_signed_source_prevents_the_later_offer() {
    trace(Some(FIRST), None, ASK, Some(OFFER), None, true)
}

// All arms share the same job schedule, active sibling, cadence and tools.
// Expected values never enter either model or the trusted host.
fn trace(
    source: Option<&str>,
    counter: Option<&str>,
    mode: &str,
    focus: Option<&str>,
    statement: Option<&str>,
    revoked: bool,
) {
    let db = Db::new();
    let sibling = db.mount(
        NOW,
        "sibling",
        "sdk.direct",
        CHAT,
        Arc::new(Reader::default()),
    );
    install(&sibling);
    for i in 0..4 {
        run_turn(&sibling, &format!("peer-{i}"), &LearningModel::new(true));
    }
    learn(&sibling, "peer-strategy", None, &Consumer::default());
    assert!(sibling.subject_attention_opportunity().unwrap().is_some());
    drop(sibling);
    let runtime = db.open(NOW);
    install(&runtime);
    for i in 0..4 {
        run_turn(&runtime, &format!("seed-{i}"), &LearningModel::new(true));
    }
    drop(runtime);
    let consumer = Consumer::default();
    for (i, (id, entry)) in [
        ("experience", source),
        ("revision", counter),
        ("settlement", None),
    ]
    .into_iter()
    .enumerate()
    {
        let runtime = db.open(NOW + ((i + 1) as u64) * 18000);
        install_model(&runtime, i as u64 + 2, "synthetic");
        learn(&runtime, id, entry, &consumer);
        assert_eq!(
            runtime.read_autonomy_cadence().unwrap().idle_interval_secs,
            Some(900)
        );
        if i == 0 && counter.is_some() {
            assert_eq!(
                consumer.modes.lock().unwrap().last().map(String::as_str),
                Some(ASK)
            );
            assert_eq!(
                consumer.focus.lock().unwrap().last().map(String::as_str),
                Some(OFFER)
            );
        }
    }
    assert_eq!(
        consumer.modes.lock().unwrap().last().map(String::as_str),
        Some(mode)
    );
    assert_eq!(
        consumer.focus.lock().unwrap().last().map(String::as_str),
        focus
    );

    let subject = default_agent_subject_id(AGENT);
    if revoked {
        withdraw(&db.open(DUE - 1));
    }
    for (id, channel, chat) in [
        ("sibling", "sdk.direct", CHAT),
        (&subject, "sdk.direct", "unrelated"),
        (&subject, "external", CHAT),
    ] {
        let reader = Arc::new(Reader::default());
        let runtime = db.mount(DUE, id, channel, chat, reader.clone());
        private(&runtime);
        let other = runtime.subject_attention_opportunity().unwrap();
        if id == "sibling" {
            assert!(other.is_some())
        }
        assert!(other.and_then(|o| o.next_review_at()).is_none());
        assert!(reader.0.lock().unwrap().is_empty());
    }
    // Switch the installed governance binding and mount fresh private clients.
    // The same deterministic consumer is used throughout, with no access to
    // the source fixture or earlier model instances.
    let reader = Arc::new(Reader::default());
    let runtime = db.mount(DUE, &subject, "sdk.direct", CHAT, reader.clone());
    install_model(&runtime, 5, "other");
    private(&runtime);
    let opportunity = runtime.subject_attention_opportunity().unwrap();
    if revoked {
        assert!(opportunity.is_none());
        assert!(reader.0.lock().unwrap().is_empty());
        assert!(db.host.effects.lock().unwrap().is_empty());
        drop(runtime);
        let again = Arc::new(Reader::default());
        let restored = db.mount(DUE + DAY, &subject, "sdk.direct", CHAT, again.clone());
        install_model(&restored, 6, "synthetic");
        private(&restored);
        assert!(restored.subject_attention_opportunity().unwrap().is_none());
        assert!(again.0.lock().unwrap().is_empty());
        return;
    }
    let opportunity = opportunity.unwrap();
    assert_eq!(opportunity.next_review_at(), focus.map(|_| DUE));
    // No external stimulus in this scenario. A missing deadline cannot
    // justify scheduling a model turn or claiming an intentional silence.
    if opportunity.next_review_at().is_some() {
        runtime
            .run_subject_cognition_turn(opportunity, PressureLevel::Normal)
            .unwrap();
    }
    assert_eq!(
        *reader.0.lock().unwrap(),
        vec![
            focus.map(String::from);
            usize::from(focus.is_some()) + usize::from(statement.is_some())
        ]
    );
    let expected = statement.into_iter().collect::<Vec<_>>();
    assert_eq!(*db.host.effects.lock().unwrap(), expected);
    drop(runtime);
    let second = Arc::new(Reader::default());
    let runtime = db.mount(DUE + DAY, &subject, "sdk.direct", CHAT, second.clone());
    install_model(&runtime, 6, "synthetic");
    private(&runtime);
    let next = runtime.subject_attention_opportunity().unwrap().unwrap();
    assert_eq!(next.next_review_at(), statement.map(|_| DUE + DAY));
    if next.next_review_at().is_some() {
        runtime
            .run_subject_cognition_turn(next, PressureLevel::Normal)
            .unwrap();
    }
    assert_eq!(
        *second.0.lock().unwrap(),
        vec![Some(AFTER.to_string()); usize::from(statement.is_some())]
    );
    assert_eq!(*db.host.effects.lock().unwrap(), expected);
}

#[test]
fn learning_binding_survives_mounting_a_private_cognition_model() {
    let db = Db::new();
    let configured = Arc::new(LearningModel::new(true));
    let runtime = db.mount(
        NOW,
        &default_agent_subject_id(AGENT),
        "sdk.direct",
        CHAT,
        configured.clone(),
    );
    install(&runtime);
    let bound = LearningModel::new(true);
    runtime
        .finalize_turn(signed_persona_request(&runtime, "joint-mount"))
        .unwrap();
    let cycle = MemoryLearningEngine::attach(runtime.clone())
        .unwrap()
        .run_due_cycle(
            MemoryLearningCycleRequest {
                lease_owner: "worker:joint".into(),
                lease_duration_secs: 60,
            },
            &mut Port(&bound),
        )
        .unwrap();
    assert!(matches!(
        *cycle.outcome,
        MemoryLearningCycleOutcome::Completed(_)
    ));
    assert_eq!(
        (
            configured.calls.load(Ordering::SeqCst),
            bound.calls.load(Ordering::SeqCst)
        ),
        (0, 1)
    );
}

#[test]
#[cfg(feature = "nonproduction-replay-harness")]
fn direct_governance_cannot_override_the_configured_model() {
    let db = Db::new();
    let configured = Arc::new(LearningModel::new(true));
    let runtime = db.mount(
        NOW,
        &default_agent_subject_id(AGENT),
        "sdk.direct",
        CHAT,
        configured.clone(),
    );
    install(&runtime);
    let job_id = runtime
        .finalize_turn(signed_persona_request(&runtime, "direct"))
        .unwrap()
        .memory_consolidation
        .job_id
        .unwrap();
    let job = runtime
        .governance_job_status(MemoryGovernanceJobStatusRequest {
            job_id: job_id.clone(),
        })
        .unwrap()
        .job;
    let PostTurnGovernanceExecutionBindingV1::Bound {
        binding_id,
        binding_revision,
    } = job.execution_binding
    else {
        panic!("missing binding")
    };
    let lease_owner = "worker:joint".to_string();
    let leased = runtime
        .claim_governance_job(MemoryGovernanceJobClaimRequest {
            job_id: job_id.clone(),
            lease_owner: lease_owner.clone(),
            lease_until: NOW + 60,
            authority: runtime
                .prepare_governance_attempt_authority(MemoryGovernanceAttemptAuthorityRequest {
                    job_id: job_id.clone(),
                    binding_id,
                    binding_revision,
                    model_id: "synthetic".into(),
                })
                .unwrap()
                .authority,
        })
        .unwrap()
        .job;
    let replacement = LearningModel::new(true);
    let report = runtime
        .run_claimed_governance(
            &mut support::StaticHttpClient,
            Some(&replacement),
            MemoryGovernanceJobRunRequest {
                job_id,
                lease_owner,
                lease_epoch: leased.lease_epoch,
            },
        )
        .unwrap();
    assert!(report.job.receipt.is_some());
    assert_eq!(
        (
            configured.calls.load(Ordering::SeqCst),
            replacement.calls.load(Ordering::SeqCst)
        ),
        (1, 0)
    );
}
