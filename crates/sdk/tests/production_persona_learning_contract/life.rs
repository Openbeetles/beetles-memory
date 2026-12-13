use super::*;

fn blank() -> Arc<MemoryRuntime> {
    let store = support::open_memory_store(
        StoreBackendConfig::in_memory(support::host_test_profile()).unwrap(),
    )
    .unwrap();
    runtime_for_store(store, "growing-persona")
}

fn turn(runtime: &MemoryRuntime, query: &str) -> MemoryProjectionOutput {
    let mut request = projection_request(MemoryRecallTemporalOperation::Current);
    request.binding = ProceduralProjectionBindingV1::Turn {
        turn_id: "probe-5".into(),
    };
    request.user_query = query.into();
    let output = runtime.project(request).unwrap();
    assert!(output.report().selection_receipt().is_some());
    output
}

#[test]
fn blank_projection_needs_no_history_and_does_not_create_a_user_or_soul() {
    let runtime = blank();
    for query in ["", "你好", ""] {
        let output = turn(&runtime, query);
        assert!(output.provider_payload().recent_messages().is_empty());
        assert!(matches!(
            runtime
                .read_subject_soul(SubjectSoulReadRequestV1 {
                    target_subject_id: runtime.subject_id().into(),
                    selector: SubjectSoulReadSelectorV1::Current,
                    view: SubjectSoulReadViewV1::OperatorSafe,
                })
                .unwrap(),
            SubjectSoulReadOutcomeV1::ImplicitUnseeded { .. }
        ));
    }
}

#[test]
fn same_scene_tracks_governed_history_across_binding_changes_and_withdrawal() {
    for (observations, growth, expected) in [(3, true, false), (4, false, false), (4, true, true)] {
        let runtime = blank();
        install(&runtime);
        for i in 0..observations {
            run_turn(&runtime, &format!("t{i}"), &LearningModel::new(growth));
        }
        let check = |expected: bool| {
            let output = turn(&runtime, "How do you approach uncertain claims?");
            let block = output.provider_payload().system_memory_block();
            assert_eq!(block.contains(GROWTH), expected);
            assert!(!output.report().ui_api_projection().contains(GROWTH));
            assert!(!output.report().gateway_audit().block.contains(GROWTH));
            assert!(!output.report().operator_projection().contains(GROWTH));
            assert!(!output.report().shared_fact_projection().contains(GROWTH));
        };
        check(expected);
        install_model(&runtime, 2, "other");
        check(expected);
        install_model(&runtime, 3, "synthetic");
        check(expected);
        runtime
            .request_transcript_lifecycle(MemoryTranscriptLifecycleRequest {
                memory_space_id: runtime.memory_space_id().into(),
                channel_id: runtime.scope().channel.clone(),
                conversation_id: runtime.scope().chat_id.clone(),
                turn_id: Some("t0".into()),
                transition: TranscriptLifecycleTransition::DeleteRaw,
                reason: "withdraw_observation_source".into(),
            })
            .unwrap();
        check(false);
    }
}

// The simulated consumer has no store access, group label, or governance output.
fn choose(payload: &ProviderProjectionPayload) -> &'static str {
    if payload.system_memory_block().contains(GROWTH) {
        "I would flag the uncertainty before offering a conclusion."
    } else {
        "I would first list the available sources."
    }
}

#[test]
fn signed_response_depends_on_current_mount_and_survives_as_an_experience() {
    let mut replies = Vec::new();
    for growth in [false, true] {
        let runtime = blank();
        install(&runtime);
        for i in 0..4 {
            run_turn(&runtime, &format!("prior-{i}"), &LearningModel::new(growth));
        }
        let query = "How do you approach uncertain claims?";
        let projection = turn(&runtime, query);
        let answer = choose(projection.provider_payload());
        runtime
            .finalize_turn(signed_exchange(
                &runtime,
                "probe-5",
                &projection,
                query,
                answer,
            ))
            .unwrap();
        let mut next = projection_request(MemoryRecallTemporalOperation::Current);
        next.binding = ProceduralProjectionBindingV1::Turn {
            turn_id: "probe-6".into(),
        };
        let delivered = runtime.project(next).unwrap();
        assert_eq!(
            delivered
                .provider_payload()
                .recent_messages()
                .iter()
                .filter(|msg| msg.content == answer)
                .count(),
            1
        );
        replies.push(answer);
    }
    assert_ne!(replies[0], replies[1]);
}

#[cfg(feature = "sqlite-store")]
#[path = "life/three_routes.rs"]
mod three_routes;
