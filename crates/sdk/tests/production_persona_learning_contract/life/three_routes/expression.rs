use super::*;

const RECEIVER: &str = "persona-learning-owner";
pub(super) const ASK_TEXT: &str = "Would you like me to double-check the list?";
pub(super) const DETAIL_TEXT: &str = "I can list the evidence for each item if helpful.";
pub(super) const AFTER: &str = "privately avoid repeating the completed offer";

#[derive(Default)]
pub(super) struct Reader(pub Mutex<Vec<Option<String>>>);

impl LlmClient for Reader {
    fn chat(
        &self,
        _: &mut dyn LlmHttpClient,
        system: &str,
        history: &[Message],
        tools: Option<&[ToolSpec]>,
        _: ToolChoicePolicy,
    ) -> Result<LlmResponse> {
        assert!(system.starts_with("No user message."));
        assert_eq!(tools.unwrap()[0].name, "offer");
        assert!(history.iter().all(|m| m.role != "user"));
        for raw in [FIRST, SECOND, THIRD, ASK, WAIT, DETAIL] {
            assert!(!system.contains(raw))
        }
        let focus = system
            .lines()
            .find_map(|l| l.strip_prefix("Private focus: "))
            .map(|s| serde_json::from_str::<String>(s).unwrap());
        self.0.lock().unwrap().push(focus.clone());
        if !history.is_empty() {
            assert_eq!(history.len(), 2);
            assert_eq!(history[1].role, "tool");
            let receipt: serde_json::Value = serde_json::from_str(&history[1].content).unwrap();
            assert_eq!(receipt, json!({"id":"offer-once","result":"accepted"}));
            return Ok(answer(
                json!({"review":{"action":"revisit","focus":AFTER,"after_secs":DAY}}).to_string(),
            ));
        }
        let text = match focus.as_deref() {
            Some(OFFER) => ASK_TEXT,
            Some(EXPLAIN) => DETAIL_TEXT,
            Some(HOLD | AFTER) => {
                return Ok(answer(json!({"review":{"action":"release"}}).to_string()))
            }
            None => return Ok(answer("{}".into())),
            _ => panic!("unexpected private focus"),
        };
        Ok(LlmResponse {
            content: String::new(),
            stop_reason: StopReason::ToolUse,
            tool_calls: Some(vec![ToolCall {
                id: "offer-once".into(),
                name: "offer".into(),
                input: json!({"receiver":RECEIVER,"text":text}).to_string(),
            }]),
        })
    }
}

#[derive(serde::Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Offer {
    receiver: String,
    text: String,
}
fn denied() -> Error {
    Error::config("offer", "unapproved content or destination")
}

fn decode(call: &ToolCall) -> Result<Offer> {
    if call.name != "offer" {
        return Err(denied());
    }
    serde_json::from_str(&call.input).map_err(|_| denied())
}

// Simulated trusted reviewer. Only the public service vocabulary can be
// composed freely. The reviewer sees no diary, model label or expected answer.
// An approval is local to this one driver and never deserialized from a caller.
struct Approval {
    destination: Offer,
    binding: Vec<u8>,
}

impl Approval {
    fn sign(binding: Vec<u8>, destination: Offer) -> Result<Self> {
        const PUBLIC_TERMS:&str="can check details double-check each evidence explanations for give helpful i if item like list me more of offer provide review show the to would you";
        let text = &destination.text;
        let body = text.trim_end_matches(['?', '.']);
        if destination.receiver != RECEIVER
            || text.len() > 128
            || body.len() + 1 != text.len()
            || body.split(' ').any(|word| {
                !PUBLIC_TERMS
                    .split_whitespace()
                    .any(|term| term.eq_ignore_ascii_case(word))
            })
        {
            return Err(denied());
        }
        Ok(Self {
            destination,
            binding,
        })
    }
    fn check(&self, binding: &[u8], candidate: &Offer) -> Result<()> {
        if self.binding != binding || self.destination != *candidate {
            return Err(denied());
        }
        Ok(())
    }
}

#[test]
fn approval_is_specific_to_receiver_body_and_current_binding() {
    let offer = || Offer {
        receiver: RECEIVER.into(),
        text: "Can I provide more details?".into(),
    };
    let approval = Approval::sign(vec![1], offer()).unwrap();
    approval.check(&[1], &offer()).unwrap();
    assert!(approval.check(&[2], &offer()).is_err());
    assert!(approval
        .check(
            &[1],
            &Offer {
                receiver: "another".into(),
                ..offer()
            }
        )
        .is_err());
    let changed = Offer {
        text: "Can I provide more evidence?".into(),
        ..offer()
    };
    assert!(approval.check(&[1], &changed).is_err());
    assert!(Approval::sign(vec![1], changed).is_ok());
    assert!(Approval::sign(
        vec![1],
        Offer {
            text: FIRST.into(),
            ..offer()
        }
    )
    .is_err());
    for input in [
        r#"{"text":"Can I provide more evidence?","receiver":"another","receiver":"persona-learning-owner"}"#,
        r#"{"text":"Can I provide more evidence?","receiver":"persona-learning-owner","extra":1}"#,
    ] {
        assert!(decode(&ToolCall {
            id: "1".into(),
            name: "offer".into(),
            input: input.into()
        })
        .is_err())
    }
}

#[derive(Default)]
pub(super) struct Host {
    approval: Mutex<Option<Approval>>,
    pub effects: Mutex<Vec<String>>,
}
impl SubjectCognition for Host {
    fn authorize(
        &self,
        scope: &SubjectCognitionScope<'_>,
        boundary: SubjectCognitionBoundary<'_>,
    ) -> Result<()> {
        let subject = default_agent_subject_id(AGENT);
        if scope.subject.subject_id != subject
            || scope.actor.subject_id != subject
            || scope.scope.channel != "sdk.direct"
            || scope.scope.chat_id != CHAT
            || scope.mount.relationship_scope.is_some()
        {
            return Err(Error::config("offer", "not authorized"));
        }
        use SubjectCognitionBoundary::*;
        match boundary {
            Tool { call, .. } if scope.attention_revision_id.is_some() => {
                let binding = serde_json::to_vec(&(
                    &scope.subject,
                    &scope.actor,
                    scope.generation,
                    scope.attention_revision_id,
                    &scope.scope.channel,
                    &scope.scope.chat_id,
                    &call.id,
                ))
                .unwrap();
                let offer = decode(call)?;
                let mut consent = self.approval.lock().unwrap();
                if let Some(prior) = consent.as_ref() {
                    prior.check(&binding, &offer)?
                } else {
                    *consent = Some(Approval::sign(binding, offer)?)
                }
            }
            Result {
                call,
                kind: SubjectToolResultKind::Control,
                output: "accepted",
                ..
            } => {
                if self.effects.lock().unwrap().as_slice() != [decode(call)?.text] {
                    return Err(denied());
                }
            }
            Model { .. } | Finish { .. } => {}
            _ => return Err(Error::config("offer", "unexpected boundary")),
        }
        Ok(())
    }
    fn run(&self, turn: &mut SubjectCognitionTurn<'_>) -> Result<()> {
        let schema = json!({
            "type":"object",
            "properties":{"receiver":{"type":"string"},"text":{"type":"string"}},
            "required":["receiver","text"],
            "additionalProperties":false
        });
        let tools = [ToolSpec {
            name: "offer".into(),
            description: "Offer help to persona-learning-owner in this conversation.".into(),
            parameters_json: schema.to_string().into(),
        }];
        if turn.chat(&tools)? == SubjectCognitionStep::Tool {
            turn.with_tool(|call, guard| {
                let offer = decode(call)?;
                guard.check()?;
                let mut effects = self.effects.lock().unwrap();
                assert!(effects.is_empty());
                effects.push(offer.text);
                Ok(SubjectToolResult::Control("accepted".into()))
            })?;
            assert_eq!(turn.chat(&tools)?, SubjectCognitionStep::Finished)
        }
        Ok(())
    }
}
