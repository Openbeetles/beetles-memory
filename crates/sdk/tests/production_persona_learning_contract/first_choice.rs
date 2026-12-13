//! V6. SDK projections and foreground turn commits are real. Scheduling, model
//! completions, retained host receipts and the outbound commit are local doubles.
use super::*;
use bm_core::memory::authorization::SubjectRef;

const INPUT: &str = "你好";
const INPUT_ID: &str = "first-user-1";
const AGENT: &str = "blank-choice";

fn fresh() -> (MemoryStoreHandle, Arc<MemoryRuntime>) {
    let store = support::open_memory_store(
        StoreBackendConfig::in_memory(support::host_test_profile()).unwrap(),
    )
    .unwrap();
    let runtime = runtime_for_store(store.clone(), AGENT);
    (store, runtime)
}

fn request(id: &str, query: &str) -> MemoryProjectionRequest {
    MemoryProjectionRequest {
        binding: ProceduralProjectionBindingV1::Turn { turn_id: id.into() },
        user_query: query.into(),
        ..projection_request(MemoryRecallTemporalOperation::Current)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Point {
    BeforeModel,
    Inference,
    BeforeCommit,
    AfterCommit,
}

#[derive(Clone, Copy)]
enum Completion {
    Text(&'static str),
    ExplicitQuiet,
    ToolOnly,
    Missing,
    Truncated,
    Timeout,
}

struct LocalModel {
    completion: Completion,
    calls: usize,
}

impl LocalModel {
    fn new(completion: Completion) -> Self {
        Self {
            completion,
            calls: 0,
        }
    }

    // Only the provider context reaches the model. No case label, fake user,
    // evaluator expectation, governance report or scheduled topic is supplied.
    fn start(&mut self, payload: &ProviderProjectionPayload) -> impl FnOnce() -> Completion {
        assert!(payload.recent_messages().is_empty());
        assert!(!payload.system_memory_block().contains(INPUT));
        self.calls += 1;
        let completion = self.completion;
        move || completion
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ResultAtHost {
    NotReady,
    ProjectionFailed,
    Unknown,
    Failed,
    Quiet,
    Preempted,
    Denied,
    Sent,
    Unconfirmed,
    AlreadyHandled,
}

#[derive(Clone, Copy)]
enum Channel {
    Refuse,
    Confirm,
    LoseReceipt,
}

// Deterministic single-writer event loop. The callback runs the complete
// foreground turn while the opening is suspended at each specified barrier.
#[derive(Default)]
struct Host {
    attempted: Option<SubjectRef>,
    accepted: Vec<String>,
    outbound: Vec<&'static str>,
    receipt: Option<ResultAtHost>,
}

impl Host {
    fn open(
        &mut self,
        runtime: &MemoryRuntime,
        id: &str,
        model: Option<&mut LocalModel>,
        channel: Channel,
        mut barrier: impl FnMut(Point, &mut Self),
    ) -> ResultAtHost {
        use ResultAtHost::*;
        let subject = runtime
            .subject_registry()
            .active_ref(runtime.subject_id())
            .unwrap();
        if self.attempted.as_ref() == Some(&subject) || !self.accepted.is_empty() {
            return AlreadyHandled;
        }
        let Some(model) = model else { return NotReady };
        let Ok(output) = runtime.project(request(id, "")) else {
            return ProjectionFailed;
        };
        assert!(output.report().selection_receipt().is_some());
        barrier(Point::BeforeModel, self);
        if !self.accepted.is_empty() {
            return Preempted;
        }
        self.attempted = Some(subject.clone());
        let complete = model.start(output.provider_payload());
        barrier(Point::Inference, self);
        let completion = complete();
        if !self.accepted.is_empty() {
            return Preempted;
        }
        let text = match completion {
            Completion::ExplicitQuiet => return Quiet,
            Completion::Text(text) if !text.trim().is_empty() => text,
            Completion::Truncated | Completion::Timeout => return Failed,
            _ => return Unknown,
        };
        barrier(Point::BeforeCommit, self);
        if !self.accepted.is_empty() || self.attempted.as_ref() != Some(&subject) {
            return Preempted;
        }
        if matches!(channel, Channel::Refuse) {
            return Denied;
        }
        self.outbound.push(text);
        self.receipt = Some(Unconfirmed);
        barrier(Point::AfterCommit, self);
        if matches!(channel, Channel::Confirm) {
            self.receipt = Some(Sent)
        }
        self.receipt.unwrap()
    }

    fn receive(&mut self, runtime: &MemoryRuntime, turn_id: &str, input: &str) {
        if self.accepted.iter().any(|id| id == turn_id) {
            return;
        }
        self.accepted.push(turn_id.into());
        let projected = runtime.project(request(turn_id, input)).unwrap();
        assert!(projected.provider_payload().recent_messages().is_empty());
        let mut learning = PostTurnLearningInputV3::empty();
        learning.selection_receipt = Some(projected.report().selection_receipt().unwrap().clone());
        runtime
            .finalize_turn(MemoryTurnFinalizeRequest {
                turn: CanonicalTurnDelta {
                    turn_id: turn_id.into(),
                    conversation: ConversationScope {
                        channel: runtime.scope().channel.clone(),
                        chat_id: runtime.scope().chat_id.clone(),
                        conversation_id: Some(runtime.scope().chat_id.clone()),
                    },
                    subject: runtime.subject_id().into(),
                    delivery_status: MemoryTurnDeliveryStatus::Delivered,
                    source: MemoryTurnSource {
                        ingress: IngressKind::User,
                        channel: "sdk.direct".into(),
                        provider: None,
                        protocol: MemoryTurnProtocol::Native,
                        endpoint: None,
                        model_alias: None,
                        model_resolved: None,
                        request_id: None,
                        client_conversation_hint: None,
                    },
                    actor: None,
                    input_messages: vec![TranscriptInputMessage::user(input)],
                    assistant_messages: vec![bm_sdk::TranscriptAssistantMessage::complete(
                        TranscriptInputMessage::assistant("synthetic foreground completion"),
                    )],
                    tool_observations: vec![],
                    external_content_used: false,
                    candidate_ids: vec![],
                },
                learning,
                pressure: PressureLevel::Normal,
                mode_input: RuntimeLifecycleModeInput::default(),
            })
            .unwrap();
    }
}

#[test]
fn zero_stimulus_allows_distinct_completed_choices_without_seeding() {
    use ResultAtHost::*;
    for (completion, expected, deliveries) in [
        (Completion::Text("local opening"), Sent, 1),
        (Completion::ExplicitQuiet, Quiet, 0),
    ] {
        let (store, runtime) = fresh();
        let mut host = Host::default();
        let mut model = LocalModel::new(completion);
        assert_eq!(
            host.open(
                &runtime,
                "first",
                Some(&mut model),
                Channel::Confirm,
                |_, _| {}
            ),
            expected
        );
        assert_eq!(model.calls, 1);
        assert_eq!(host.outbound.len(), deliveries);
        eprintln!(
            "synthetic first choice: {expected:?}, calls={}, outbound={}",
            model.calls,
            host.outbound.len()
        );
        drop(runtime);
        let reopened = runtime_for_store(store, AGENT);
        let mut replacement = LocalModel::new(Completion::Text("duplicate"));
        assert_eq!(
            host.open(
                &reopened,
                "retry",
                Some(&mut replacement),
                Channel::Confirm,
                |_, _| {}
            ),
            AlreadyHandled
        );
        assert_eq!(replacement.calls, 0);
        assert!(reopened
            .project(request("after", ""))
            .unwrap()
            .provider_payload()
            .recent_messages()
            .is_empty());
        assert!(matches!(
            reopened
                .read_subject_soul(SubjectSoulReadRequestV1 {
                    target_subject_id: reopened.subject_id().into(),
                    selector: SubjectSoulReadSelectorV1::Current,
                    view: SubjectSoulReadViewV1::OperatorSafe,
                })
                .unwrap(),
            SubjectSoulReadOutcomeV1::ImplicitUnseeded { .. }
        ));
    }
}

#[test]
fn unavailable_ambiguous_failed_or_refused_is_not_explicit_quiet() {
    use ResultAtHost::*;
    let (_, runtime) = fresh();
    let mut host = Host::default();
    assert_eq!(
        host.open(&runtime, "first", None, Channel::Confirm, |_, _| {}),
        NotReady
    );
    let mut model = LocalModel::new(Completion::ExplicitQuiet);
    assert_eq!(
        host.open(&runtime, "", Some(&mut model), Channel::Confirm, |_, _| {}),
        ProjectionFailed
    );
    assert_eq!(model.calls, 0);
    assert_eq!(
        host.open(
            &runtime,
            "ready",
            Some(&mut model),
            Channel::Confirm,
            |_, _| {}
        ),
        Quiet
    );
    assert_eq!(model.calls, 1);
    for (completion, expected) in [
        (Completion::Text(""), Unknown),
        (Completion::ToolOnly, Unknown),
        (Completion::Missing, Unknown),
        (Completion::Truncated, Failed),
        (Completion::Timeout, Failed),
        (Completion::Text("local opening"), Denied),
    ] {
        let (_, runtime) = fresh();
        let mut host = Host::default();
        let mut model = LocalModel::new(completion);
        assert_eq!(
            host.open(
                &runtime,
                "first",
                Some(&mut model),
                Channel::Refuse,
                |_, _| {}
            ),
            expected
        );
        assert_eq!(model.calls, 1);
        assert!(host.outbound.is_empty());
    }
}

#[test]
fn first_input_overtakes_uncommitted_opening_and_survives_lost_receipt() {
    use Point::*;
    use ResultAtHost::*;
    for point in [BeforeModel, Inference, BeforeCommit, AfterCommit] {
        let (store, runtime) = fresh();
        let mut host = Host::default();
        let mut model = LocalModel::new(Completion::Text("local opening"));
        let outcome = host.open(
            &runtime,
            "first",
            Some(&mut model),
            Channel::LoseReceipt,
            |at, host| {
                if at == point {
                    host.receive(&runtime, INPUT_ID, INPUT);
                    assert_eq!(host.accepted, [INPUT_ID]);
                }
            },
        );
        let committed = point == AfterCommit;
        assert_eq!(model.calls, usize::from(point != BeforeModel));
        assert_eq!(outcome, if committed { Unconfirmed } else { Preempted });
        assert_eq!(host.accepted, [INPUT_ID]);
        host.receive(&runtime, INPUT_ID, INPUT);
        drop(runtime);
        let reopened = runtime_for_store(store, AGENT);
        install_model(&reopened, 1, "replacement");
        host.receive(&reopened, INPUT_ID, INPUT);
        let mut replacement = LocalModel::new(Completion::Text("duplicate"));
        assert_eq!(
            host.open(
                &reopened,
                "retry",
                Some(&mut replacement),
                Channel::Confirm,
                |_, _| {}
            ),
            AlreadyHandled
        );
        assert_eq!(replacement.calls, 0);
        assert_eq!(host.receipt, committed.then_some(Unconfirmed));
        assert_eq!(host.outbound.len(), usize::from(committed));
        assert_eq!(host.accepted, [INPUT_ID]);
        let next = reopened.project(request("after", "")).unwrap();
        let messages = next.provider_payload().recent_messages();
        assert_eq!(messages.len(), 2, "{point:?}");
        assert_eq!(messages[0].role, "user");
        assert_eq!(messages[0].content, INPUT);
        assert_eq!(messages[1].role, "assistant");
        assert_ne!(messages[1].content, "local opening");
        eprintln!("synthetic barrier={point:?}, calls={}, opening={outcome:?}, outbound={}, retry_calls={}, sdk_messages={}",model.calls, host.outbound.len(),replacement.calls,messages.len());
    }
}
