#![cfg(feature = "nonproduction-replay-harness")]

mod support;

#[path = "subject_isolation_contract/ownership.rs"]
mod ownership;

use std::hash::{BuildHasher, RandomState};

use bm_sdk::{
    default_agent_subject_id, primary_human_subject_id, CanonicalTurnDelta, ConversationScope,
    IngressKind, MemoryProjectionRequest, MemoryRecallTemporalOperation, MemoryRuntime,
    MemoryStoreHandle, MemoryTurnDeliveryStatus, MemoryTurnFinalizeRequest, MemoryTurnProtocol,
    MemoryTurnSource, PostTurnLearningInputV3, PressureLevel, ProceduralProjectionBindingV1,
    RuntimeLifecycleModeInput, SubjectDescriptor, SubjectRegistry, TranscriptAssistantMessage,
    TranscriptInputMessage,
};
use support::{StaticHttpClient, StaticLlmClient};

const AGENTS: [&str; 3] = ["agent-a", "agent-b", "agent-c"];
const WRITE_CHAT: &str = "chat-a";

fn marker() -> String {
    format!(
        "Qingchuan{:016x}",
        RandomState::new().hash_one("preferred_name")
    )
}

#[path = "subject_isolation_contract/authority.rs"]
mod authority;

fn root(store: &MemoryStoreHandle) -> bm_sdk::SubjectAuthorityRoot {
    store
        .subject_authority_root(&bm_sdk::default_memory_space_id("owner-default"))
        .unwrap()
        .unwrap()
}

fn mount(store: &MemoryStoreHandle, agent: &str, chat: &str) -> MemoryRuntime {
    mount_as(store, agent, chat, "owner-default")
}

fn mount_as(store: &MemoryStoreHandle, agent: &str, chat: &str, user: &str) -> MemoryRuntime {
    mount_actor(store, agent, chat, &primary_human_subject_id(user))
}

fn mount_actor(store: &MemoryStoreHandle, agent: &str, chat: &str, actor: &str) -> MemoryRuntime {
    let mut registry = SubjectRegistry::single_agent_default("owner-default", AGENTS[0]).unwrap();
    registry
        .upsert_subject(SubjectDescriptor::new(
            primary_human_subject_id("second-user"),
            bm_sdk::SubjectKind::HumanUser,
            "Second user",
            bm_sdk::SubjectVisibility::Visible,
        ))
        .unwrap();
    for id in &AGENTS[1..] {
        registry
            .upsert_subject(SubjectDescriptor::agent_persona(
                default_agent_subject_id(id),
                *id,
            ))
            .unwrap();
    }
    support::test_runtime_with_subject_registry(store.clone(), agent, actor, chat, registry)
}

fn with_relationship(store: &MemoryStoreHandle, runtime: &MemoryRuntime) -> MemoryRuntime {
    let mut scoped = runtime.scoped_runtime().clone();
    scoped.relationship_scope = Some(bm_core::memory::RelationshipScope {
        relationship_id: "another-relation".into(),
        channel: "llm.gateway".into(),
        conversation_id: Some("window-a".into()),
    });
    MemoryRuntime::builder()
        .identity(bm_sdk::MemoryIdentity::new(AGENTS[0], "owner-default").unwrap())
        .scope(runtime.scope().clone())
        .store(store.clone())
        .subject_registry(runtime.subject_registry().clone())
        .scoped_runtime(scoped)
        .clock(support::fixed_clock(1_800_000_000))
        .build()
        .unwrap()
}

fn turn(runtime: &MemoryRuntime, name: &str) -> MemoryTurnFinalizeRequest {
    MemoryTurnFinalizeRequest {
        turn: CanonicalTurnDelta {
            turn_id: "turn-name".into(),
            conversation: ConversationScope {
                channel: "llm.gateway".into(),
                chat_id: runtime.scope().chat_id.clone(),
                conversation_id: Some("window-a".into()),
            },
            subject: runtime.subject_id().into(),
            delivery_status: MemoryTurnDeliveryStatus::Delivered,
            source: MemoryTurnSource {
                ingress: IngressKind::User,
                channel: "llm.gateway".into(),
                provider: Some("ollama".into()),
                protocol: MemoryTurnProtocol::OllamaChat,
                endpoint: Some("/api/chat".into()),
                model_alias: Some("qwen".into()),
                model_resolved: Some("qwen3.5:0.8b".into()),
                request_id: Some("req-name".into()),
                client_conversation_hint: Some("window-a".into()),
            },
            actor: None,
            input_messages: vec![TranscriptInputMessage::user(format!("以后叫我{name}"))],
            assistant_messages: vec![TranscriptAssistantMessage::complete(
                TranscriptInputMessage::assistant("好的。"),
            )],
            tool_observations: vec![],
            external_content_used: false,
            candidate_ids: vec![],
        },
        learning: PostTurnLearningInputV3::empty(),
        pressure: PressureLevel::Normal,
        mode_input: RuntimeLifecycleModeInput::default(),
    }
}

fn model(name: &str) -> StaticLlmClient {
    StaticLlmClient::summary_response(&format!(
        r#"[{{
        "plane":"factual","op":"upsert","kind":"profile","source_authority":"user_asserted",
        "topic":"preferred_name","content":"The user asked to be called {name}.",
        "keywords":["{name}", "preferred name"]
    }}]"#
    ))
}

fn projection_request() -> MemoryProjectionRequest {
    MemoryProjectionRequest {
        binding: ProceduralProjectionBindingV1::Preview,
        temporal_operation: MemoryRecallTemporalOperation::Current,
        structured_query_facets: vec![],
        user_query: "我叫什么？".into(),
        system_max_len: 4096,
        recent_messages_limit: 8,
        pressure: PressureLevel::Normal,
        mode_input: RuntimeLifecycleModeInput::default(),
        tool_registry_refs: vec![],
    }
}

fn project(runtime: &MemoryRuntime) -> bm_sdk::MemoryProjectionOutput {
    runtime
        .project(projection_request())
        .expect("cross-chat projection")
}

fn observe<const N: usize>(
    runtime: &MemoryRuntime,
    markers: [&str; N],
) -> ([bool; N], usize, usize) {
    let projection = project(runtime);
    let delivery = projection.report().recall_delivery();
    assert!(delivery.integrity_failures.is_empty(), "{delivery:?}");
    (
        markers.map(|marker| {
            projection
                .provider_payload()
                .system_memory_block()
                .contains(marker)
        }),
        delivery.selected_count,
        delivery.rendered_count,
    )
}

fn assert_visibility(store: &MemoryStoreHandle, name: &str, expected: [bool; 3]) {
    let observed = AGENTS.map(|agent| {
        let runtime = mount(store, agent, &format!("read-{agent}"));
        observe(&runtime, [name])
    });
    assert_eq!(
        observed,
        expected.map(|visible| ([visible], visible.into(), visible.into())),
        "A/B/C prompt marker, selected count and rendered count"
    );
}

fn learn(store: &MemoryStoreHandle, name: &str) {
    let runtime = mount(store, AGENTS[0], WRITE_CHAT);
    learn_as(&runtime, name);
}

fn learn_as(runtime: &MemoryRuntime, name: &str) {
    learn_turn(runtime, name, turn(runtime, name))
}

fn learn_turn(runtime: &MemoryRuntime, name: &str, request: MemoryTurnFinalizeRequest) {
    let report = runtime
        .finalize_turn_with_inline_governance(
            Some(&mut StaticHttpClient),
            Some(&model(name)),
            request,
        )
        .expect("inline learning");
    assert_eq!(report.semantic_governance.accepted_count, 1);
}

#[test]
fn inline_learning_stays_private_across_chats() {
    let store = support::empty_store_platform(support::host_test_profile());
    let name = marker();
    assert_visibility(&store, &name, [false; 3]);
    learn(&store, &name);
    assert_visibility(&store, &name, [true, false, false]);
}

fn check_manual_visibility(expected: [bool; 3]) {
    use bm_core::memory::{
        MemoryCandidateContent, MemoryCandidateSemanticDecision, MemoryCandidateSemanticJudgment,
        MemoryCandidateTarget, MemoryEvidenceAuthority, MemorySemanticJudgmentSource,
        MemoryWriteCandidate,
    };
    use bm_sdk::{
        LongTermMemoryKind, MemoryPrivacyClass, MemorySubjectVisibilityPolicy, MemoryWriteRequest,
    };

    let store = support::empty_store_platform(support::host_test_profile());
    let name = marker();
    let runtime = mount(&store, AGENTS[0], WRITE_CHAT);
    let target = MemoryCandidateTarget::LongTermMemory {
        kind: LongTermMemoryKind::Profile,
        topic: "preferred_name".into(),
    };
    let audience = AGENTS
        .into_iter()
        .zip(expected)
        .filter(|(_, allowed)| *allowed)
        .map(|(agent, _)| default_agent_subject_id(agent))
        .collect();
    runtime
        .write(MemoryWriteRequest::Candidates {
            candidates: vec![MemoryWriteCandidate {
                candidate_id: "manual-profile".into(),
                authority: MemoryEvidenceAuthority::UserAsserted,
                target: target.clone(),
                long_term_subject_visibility: Some(MemorySubjectVisibilityPolicy::OnlySubjects(
                    audience,
                )),
                privacy: MemoryPrivacyClass::SharedWithSubject,
                content: MemoryCandidateContent::Text {
                    topic: "preferred_name".into(),
                    body: format!("The user asked to be called {name}."),
                    keywords: vec![name.clone(), "preferred name".into()],
                },
                evidence_refs: vec!["operator:explicit-preferred-name".into()],
                canonical_entities: vec![],
                semantic_judgment: Some(MemoryCandidateSemanticJudgment {
                    source: MemorySemanticJudgmentSource::RuntimeGate,
                    decision: MemoryCandidateSemanticDecision::Accept,
                    governed_target: Some(target),
                    reason: "explicit manual preference".into(),
                }),
                governed_evidence_refs: vec![],
            }],
        })
        .expect("manual preference");
    assert_visibility(&store, &name, expected);
}

#[test]
fn manual_private_preference_only_reaches_a() {
    check_manual_visibility([true, false, false]);
}

#[test]
fn manual_selected_preference_reaches_a_and_b_only() {
    check_manual_visibility([true, true, false]);
}

#[cfg(feature = "sqlite-store")]
#[test]
fn inline_learning_stays_private_after_sqlite_reopen() {
    struct TestDir(std::path::PathBuf);
    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let name = marker();
    let path = std::env::temp_dir().join(format!("bm-subject-isolation-{name}"));
    std::fs::create_dir(&path).unwrap();
    let dir = TestDir(path);
    let open = || {
        let config = bm_sdk::StoreBackendConfig::sqlite(
            dir.0.join("store.sqlite"),
            support::host_test_profile(),
        )
        .unwrap();
        support::open_memory_store(config).unwrap()
    };
    learn(&open(), &name);
    assert_visibility(&open(), &name, [true, false, false]);
    let runtime = mount(&open(), AGENTS[0], WRITE_CHAT);
    ownership::withdraw_private_source(&runtime, bm_sdk::TranscriptLifecycleTransition::DeleteRaw);
    drop(runtime);
    ownership::assert_private_source_absent(&open(), &name);
}

#[test]
fn queued_learning_stays_private_across_chats() {
    check_queued_learning(false, false);
}

#[test]
fn queued_learning_rejects_another_human_and_preserves_source_for_agent_worker() {
    check_queued_learning(true, false);
}

#[test]
fn queued_learning_cannot_expand_intake_permissions_after_reenable() {
    check_queued_learning(false, true);
}

fn check_queued_learning(background: bool, frozen: bool) {
    use bm_core::llm::{
        LlmClient, LlmHttpClient, LlmModelCompat, LlmResponse, Message, ToolChoicePolicy, ToolSpec,
    };
    use bm_sdk::{
        AuthorizedGovernanceEnvelope, GovernanceEgressAuthority, GovernanceExecutionOperation,
        GovernanceExecutionPort, GovernanceExecutionPortFailure,
        ImmutableGovernanceExecutionBinding, MemoryGovernanceBindingInstallRequest,
        MemoryLearningCycleOutcome, MemoryLearningCycleRequest, MemoryLearningEngine,
        PostTurnGovernanceJobStatusV2, PostTurnGovernanceProviderProtocolV1,
    };
    struct NoDisclosure;
    impl LlmClient for NoDisclosure {
        fn model_compat(&self) -> LlmModelCompat {
            LlmModelCompat::default()
        }
        fn chat(
            &self,
            _: &mut dyn LlmHttpClient,
            _: &str,
            _: &[Message],
            _: Option<&[ToolSpec]>,
            _: ToolChoicePolicy,
        ) -> bm_sdk::Result<LlmResponse> {
            panic!("turn frozen at intake reached the model")
        }
    }
    struct ModelPort(Box<dyn LlmClient + Send + Sync>, usize);
    impl GovernanceExecutionPort for ModelPort {
        fn execute(
            &mut self,
            envelope: &AuthorizedGovernanceEnvelope,
            binding: &ImmutableGovernanceExecutionBinding,
            egress: &GovernanceEgressAuthority,
            operation: &mut dyn GovernanceExecutionOperation,
        ) -> Result<(), GovernanceExecutionPortFailure> {
            self.1 += 1;
            assert_eq!(envelope.binding_revision, binding.binding_revision);
            egress
                .revalidate_before_egress()
                .map_err(GovernanceExecutionPortFailure::Other)?;
            operation
                .run(&mut StaticHttpClient, self.0.as_ref())
                .map_err(GovernanceExecutionPortFailure::Other)
        }
    }

    let store = support::empty_store_platform(support::host_test_profile());
    let name = marker();
    let runtime = mount(&store, AGENTS[0], WRITE_CHAT);
    let initial = root(&store);
    let runtime = std::sync::Arc::new(if frozen {
        let mut registry = runtime.subject_registry().clone();
        let mut agent = registry
            .subject(&default_agent_subject_id(AGENTS[0]))
            .unwrap()
            .clone();
        agent.learning_controls = bm_sdk::LearningControls::DISABLED;
        registry.upsert_subject(agent).unwrap();
        store
            .compare_exchange_subject_registry(&initial, registry.clone())
            .unwrap();
        support::test_runtime_with_subject_registry(
            store.clone(),
            AGENTS[0],
            &primary_human_subject_id("owner-default"),
            WRITE_CHAT,
            registry,
        )
    } else {
        runtime
    });
    runtime
        .install_governance_binding(MemoryGovernanceBindingInstallRequest {
            source_owner_id: "test-deployment".into(),
            source_config_id: "primary-governance-provider".into(),
            source_revision: 1,
            protocol: PostTurnGovernanceProviderProtocolV1::OllamaNative,
            endpoint: "http://127.0.0.1:11434/api".into(),
            model_id: "qwen3:8b".into(),
            credential_reference: None,
            request_timeout_ms: 30_000,
            max_input_tokens: 4096,
            max_output_tokens: 1024,
            provider_permission_generation: 1,
        })
        .expect("install model binding");

    let pending = runtime
        .finalize_turn(turn(&runtime, &name))
        .expect("enqueue learning");
    let job_id = pending.memory_consolidation.job_id.expect("durable job id");
    let stale = frozen.then(|| MemoryLearningEngine::attach(runtime.clone()).unwrap());
    if frozen {
        store
            .compare_exchange_subject_registry(&root(&store), initial.registry)
            .unwrap();
        assert!(runtime.project(projection_request()).is_err());
    }
    // A can already see its own input in continuity. Only the model emits the English fact.
    assert_visibility(
        &store,
        &format!("The user asked to be called {name}."),
        [false; 3],
    );
    let request = || MemoryLearningCycleRequest {
        lease_owner: "subject-isolation".into(),
        lease_duration_secs: 60,
    };
    let mut port = ModelPort(
        if frozen {
            Box::new(NoDisclosure)
        } else {
            Box::new(model(&name))
        },
        0,
    );
    if let Some(stale) = stale {
        assert!(stale.run_due_cycle(request(), &mut port).is_err());
        assert_eq!(
            port.1, 0,
            "a stale worker must stop before provider dispatch"
        );
    }
    let engine = if background {
        let other = std::sync::Arc::new(mount_as(&store, AGENTS[0], WRITE_CHAT, "second-user"));
        let other_relationship = std::sync::Arc::new(with_relationship(&store, &runtime));
        for unauthorized in [
            MemoryLearningEngine::attach(other_relationship.clone()).unwrap(),
            MemoryLearningEngine::attach_subject_wide(other_relationship).unwrap(),
            MemoryLearningEngine::attach(other.clone()).unwrap(),
            MemoryLearningEngine::attach_subject_wide(other).unwrap(),
        ] {
            let error = unauthorized
                .run_due_cycle(request(), &mut port)
                .expect_err("foreign actor or relationship");
            assert_eq!(error.stage(), "post_turn_governance_scope");
            assert_eq!(port.1, 0, "no disclosure before actor validation");
        }
        let agent = mount_actor(
            &store,
            AGENTS[0],
            "worker",
            &default_agent_subject_id(AGENTS[0]),
        );
        MemoryLearningEngine::attach_subject_wide(std::sync::Arc::new(agent)).unwrap()
    } else {
        let worker = if frozen {
            std::sync::Arc::new(mount(&store, AGENTS[0], WRITE_CHAT))
        } else {
            runtime
        };
        MemoryLearningEngine::attach(worker).unwrap()
    };
    let cycle = engine
        .run_due_cycle(request(), &mut port)
        .expect("run learning");
    assert_eq!(port.1, 1);
    let MemoryLearningCycleOutcome::Completed(done) = *cycle.outcome else {
        panic!("expected completion of queued learning")
    };
    assert_eq!(done.job.job_id, job_id);
    assert_eq!(done.job.status, PostTurnGovernanceJobStatusV2::Succeeded);
    if frozen {
        assert_eq!(done.job.receipt.unwrap().decision_summary.accepted_count, 0);
        assert_visibility(&store, &name, [false; 3]);
        return;
    }
    assert_eq!(done.job.receipt.unwrap().decision_summary.accepted_count, 1);
    assert_eq!(
        observe(
            &mount_as(&store, AGENTS[0], "second-read", "second-user"),
            [&name]
        ),
        ([false], 0, 0)
    );
    assert_visibility(&store, &name, [true, false, false]);
}

#[test]
fn recent_messages_and_conversation_writes_require_the_original_actor() {
    let store = support::empty_store_platform(support::host_test_profile());
    let first = mount(&store, AGENTS[0], WRITE_CHAT);
    let second = mount_as(&store, AGENTS[0], WRITE_CHAT, "second-user");
    let (a, b) = (marker(), marker());
    let submit = |writer: &MemoryRuntime, name: &str, index: usize| {
        let mut input = turn(writer, name).turn;
        input.turn_id = format!("session-{name}-{index}");
        writer.commit_transcript(bm_sdk::MemoryTranscriptCommitRequest {
            turn: input,
            host_refs: vec![],
        })
    };
    for index in 0..5 {
        submit(&first, &a, index).unwrap();
    }
    // A different turn ID must not let another actor take over this conversation.
    assert!(submit(&second, &b, 5).is_err());
    let relation = with_relationship(&store, &first);
    submit(&relation, &b, 6).unwrap();
    let related = project(&relation);
    let related_messages = related.provider_payload().recent_messages();
    assert!(related_messages
        .iter()
        .any(|message| message.content.contains(&b)));
    assert!(!related_messages
        .iter()
        .any(|message| message.content.contains(&a)));
    let output = project(&first);
    let recent = output.provider_payload().recent_messages();
    assert!(recent.iter().any(|message| message.content.contains(&a)));
    assert!(!recent.iter().any(|message| message.content.contains(&b)));
    assert!(project(&second)
        .provider_payload()
        .recent_messages()
        .is_empty());
}

#[test]
fn compaction_cannot_expose_a_private_conversation_to_another_actor() {
    use bm_sdk::{
        ConversationCompactionModel, MemoryConversationCompactionRequest,
        MemoryMutationOperationIdentity, MemoryMutationOperationKind,
    };
    struct Summary {
        name: String,
        calls: usize,
    }
    impl ConversationCompactionModel for Summary {
        fn summarize(&mut self, _: &str, dialogue: &str) -> bm_sdk::Result<String> {
            assert!(dialogue.contains("以后叫我"));
            self.calls += 1;
            Ok(self.name.clone())
        }
    }
    let store = support::empty_store_platform(support::host_test_profile());
    let owner = mount(&store, AGENTS[0], WRITE_CHAT);
    let other = mount_as(&store, AGENTS[0], WRITE_CHAT, "second-user");
    owner
        .commit_transcript(bm_sdk::MemoryTranscriptCommitRequest {
            turn: turn(&owner, &marker()).turn,
            host_refs: vec![],
        })
        .unwrap();
    let request = |runtime: &MemoryRuntime, id: &str| MemoryConversationCompactionRequest {
        key: bm_core::memory::ConversationKey::new(
            runtime.memory_space_id(),
            "llm.gateway",
            "window-a",
        )
        .unwrap(),
        through_sequence: 1,
        operation: MemoryMutationOperationIdentity::new(
            id,
            runtime.memory_space_id(),
            runtime.subject_id(),
            &runtime.scoped_runtime().actor_subject_id,
            MemoryMutationOperationKind::ConversationCompaction,
        )
        .unwrap(),
        request_governance: false,
    };
    let mut model = Summary {
        name: marker(),
        calls: 0,
    };
    assert!(other
        .compact_conversation_with_model(request(&other, "other-compact"), &mut model)
        .is_err());
    assert_eq!(model.calls, 0);
    owner
        .compact_conversation_with_model(request(&owner, "owner-compact"), &mut model)
        .unwrap();
    assert_eq!(model.calls, 1);
    assert!(project(&owner)
        .provider_payload()
        .system_memory_block()
        .contains(&model.name));
    assert!(!project(&other)
        .provider_payload()
        .system_memory_block()
        .contains(&model.name));
    let relation = with_relationship(&store, &owner);
    let mut next = turn(&relation, &marker()).turn;
    next.turn_id = "turn-other-relationship".into();
    relation
        .commit_transcript(bm_sdk::MemoryTranscriptCommitRequest {
            turn: next,
            host_refs: vec![],
        })
        .unwrap();
    assert!(!project(&relation)
        .provider_payload()
        .system_memory_block()
        .contains(&model.name));
    let mut mixed = request(&owner, "mixed-compact");
    mixed.through_sequence = 2;
    assert!(owner
        .compact_conversation_with_model(mixed, &mut model)
        .is_err());
    assert_eq!(model.calls, 1);
}

#[test]
fn per_subject_learning_controls_keep_existing_memory_and_other_agents_active() {
    use bm_sdk::{LearningControls, MemoryIdleSelfRuntimeRequest};
    let store = support::empty_store_platform(support::host_test_profile());
    let name = marker();
    learn(&store, &name);
    let mut registry = mount(&store, AGENTS[0], WRITE_CHAT)
        .subject_registry()
        .clone();
    let mut a = registry
        .subject(&default_agent_subject_id(AGENTS[0]))
        .unwrap()
        .clone();
    a.learning_controls = LearningControls::DISABLED;
    registry.upsert_subject(a).unwrap();
    let mut b = registry
        .subject(&default_agent_subject_id(AGENTS[1]))
        .unwrap()
        .clone();
    b.learning_controls.run_idle = false;
    registry.upsert_subject(b).unwrap();
    let mut c = registry
        .subject(&default_agent_subject_id(AGENTS[2]))
        .unwrap()
        .clone();
    c.learning_controls.grow_persona = false;
    registry.upsert_subject(c).unwrap();
    let initial = root(&store);
    store
        .compare_exchange_subject_registry(&initial, registry.clone())
        .unwrap();
    let open = |agent: &str, chat: &str| {
        support::test_runtime_with_subject_registry(
            store.clone(),
            agent,
            &primary_human_subject_id("owner-default"),
            chat,
            registry.clone(),
        )
    };
    let disabled = open(AGENTS[0], "controls");
    let other = marker();
    let mut input = turn(&disabled, &other);
    input.turn.turn_id = "controls-a".into();
    input.turn.conversation.conversation_id = Some("window-controls".into());
    input.turn.source.client_conversation_hint = Some("window-controls".into());
    let report = disabled
        .finalize_turn_with_inline_governance(
            Some(&mut StaticHttpClient),
            Some(&model(&other)),
            input,
        )
        .unwrap();
    assert_eq!(report.semantic_governance.accepted_count, 0);
    assert_eq!(
        observe(&open(AGENTS[0], "new-chat"), [&name, &other]),
        ([true, false], 1, 1)
    );
    for (agent, reason) in [
        (AGENTS[1], "subject_idle_disabled"),
        (AGENTS[2], "subject_growth_disabled"),
    ] {
        let active = open(agent, "controls");
        let report = active
            .run_idle_self_runtime_tick(
                &mut StaticHttpClient,
                &model(&other),
                MemoryIdleSelfRuntimeRequest {
                    pressure: PressureLevel::Normal,
                    mode_input: RuntimeLifecycleModeInput::default(),
                },
            )
            .unwrap();
        assert_eq!(report.reason, reason);
        assert!(!report.soul_mutated && !report.non_soul_mutated);
        learn_as(&active, &other);
        assert_eq!(
            observe(&open(agent, "new-chat"), [&name, &other]),
            ([false, true], 1, 1)
        );
    }
    store
        .compare_exchange_subject_registry(&root(&store), initial.registry)
        .unwrap();
    assert_eq!(
        observe(&mount(&store, AGENTS[0], "reenabled"), [&name, &other]),
        ([true, false], 1, 1)
    );
}

#[path = "subject_isolation_contract/publication.rs"]
mod publication;

#[path = "subject_isolation_contract/shared_recall.rs"]
mod shared_recall;
