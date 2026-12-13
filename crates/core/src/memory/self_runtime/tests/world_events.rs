use super::*;
use crate::memory::{
    ContinuityPulseKind, EpisodicContinuityPulseV1, SubjectWorkingContinuityV1,
    WORLD_SENSE_SYSTEM_PROMPT,
};

#[derive(Default)]
struct WorldProbe(AtomicUsize);

impl LlmClient for WorldProbe {
    fn chat(
        &self,
        _: &mut dyn LlmHttpClient,
        system: &str,
        messages: &[Message],
        _: Option<&[crate::llm::ToolSpec]>,
        _: ToolChoicePolicy,
    ) -> BeetleResult<LlmResponse> {
        let content = if system == WORLD_SENSE_SYSTEM_PROMPT {
            self.0.fetch_add(1, Ordering::SeqCst);
            assert!(!messages[0].content.contains("PRIVATE_EVENT"));
            r#"{"current_scene":"active host"}"#
        } else {
            "{}"
        };
        Ok(LlmResponse {
            content: content.into(),
            stop_reason: StopReason::EndTurn,
            tool_calls: None,
        })
    }
}

#[test]
fn world_sense_commits_only_to_the_loaded_authorized_relationship() {
    check_world_refresh(Some("relationship:custom"));
}

#[test]
fn owner_world_sense_refreshes_only_on_a_distinct_event() {
    check_world_refresh(None);
}

fn check_world_refresh(active: Option<&str>) {
    let stores = PlanningWriteSpy::default();
    let fallback = crate::memory::relationship_scope_id("agent:test", "test", "chat-1");
    let relationship = active.unwrap_or(&fallback);
    if active.is_some() {
        stores.seed(
            "relationship_runtime_input",
            relationship,
            &active_relationship_runtime_input(relationship),
        );
    }
    let model = WorldProbe::default();
    let mut swc = SubjectWorkingContinuityV1::new("space", "agent:test");
    for (step, sequence) in [1, 1, 2].into_iter().enumerate() {
        // System events are only visible in the owner scope.
        if active.is_none() {
            swc.record_pulse(
                EpisodicContinuityPulseV1 {
                    pulse_id: format!("event-{sequence}"),
                    kind: ContinuityPulseKind::SystemEvent,
                    source_channel_id: "daemon".into(),
                    source_conversation_id: "test".into(),
                    source_turn_id: format!("turn-{sequence}"),
                    source_sequence: sequence,
                    actor_speaker_id: None,
                    relationship_id: None,
                    observed_at: 90,
                    situation_gist: "PRIVATE_EVENT".into(),
                    outcome_or_commitment: String::new(),
                },
                2,
                6,
            );
        }
        let mut ctx = planning_test_context(&stores);
        ctx.active_relationship_id = active;
        ctx.system_event_watermark = swc.latest_system_event_watermark(100);
        let plan = plan_self_runtime(
            &format!("world-op-{step}"),
            SelfRuntimeInitialPlanningStateV1 {
                owner_subject_id: "agent:test".into(),
                planned_effects: Vec::new(),
            },
            &mut PlanningNullHttp,
            &model,
            ctx,
            "chat-1",
            &SelfRuntimeJobPayload {
                trigger: SelfRuntimeTrigger::IdleTick,
                source_channel: "test".into(),
                user_content: String::new(),
                reply_content: String::new(),
                tool_calls: 0,
                external_content_used: false,
                now_secs: 100,
                user_local_time: None,
            },
        )
        .unwrap();
        let effect = plan.planned_effects.iter().find_map(|effect| {
            if let SelfRuntimePlannedEffectV1::SetWorldSense { scope_id, value } = effect {
                assert_eq!(scope_id, relationship);
                Some(value)
            } else {
                None
            }
        });
        if step == 1 || (step == 2 && active.is_some()) {
            assert!(effect.is_none());
        } else {
            stores.seed(
                "world_sense",
                relationship,
                effect.expect("world-sense update"),
            );
        }
        assert_eq!(
            model.0.load(Ordering::SeqCst),
            if active.is_some() {
                1
            } else {
                sequence as usize
            }
        );
    }
}
