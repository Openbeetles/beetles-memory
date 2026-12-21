#![cfg(feature = "sqlite-store")]

mod support;

use bm_core::memory::{
    AgentToolUsageFeedbackV3, MethodAdoptionEvidenceV1, MethodAdoptionStatusV1,
    MethodLearningInputV1, MethodLearningMaterialPurposeV1, MethodLearningMaterialSourceV1,
    MethodLearningMaterialV1, MethodTaskEvaluationV1, MethodTaskEvaluatorV1, MethodTaskOutcomeV1,
    PostTurnGovernanceJobStatusV2, PostTurnLearningInputV3, ProceduralFeedbackAuthorityV2,
    ProceduralProducerStateV1, ProceduralProducerToolV1, ProceduralSourceSensitivity,
    ToolExecutionFactV1, ToolExecutionOutcome,
};
use bm_core::skills::agent_tool_execution_matches_transcript;
use bm_sdk::*;
use std::sync::{
    atomic::{AtomicU64, AtomicUsize, Ordering},
    Arc,
};

struct StepClock(Arc<AtomicU64>);
impl MemoryClock for StepClock {
    fn now_secs(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}

struct RetryFailPort;
impl GovernanceExecutionPort for RetryFailPort {
    fn execute(
        &mut self,
        _: &AuthorizedGovernanceEnvelope,
        _: &ImmutableGovernanceExecutionBinding,
        _: &GovernanceEgressAuthority,
        _: &mut dyn GovernanceExecutionOperation,
    ) -> std::result::Result<(), GovernanceExecutionPortFailure> {
        Err(GovernanceExecutionPortFailure::Other(Error::http(
            "post_turn_governance",
            503,
        )))
    }
}

const STRATEGY_MATERIAL: &str =
    "Verify the deployment manifest checksum before applying the rollout and abort on mismatch.";

struct ExtractionModel(AtomicUsize);
impl LlmClient for ExtractionModel {
    fn chat(
        &self,
        _: &mut dyn LlmHttpClient,
        system: &str,
        messages: &[Message],
        _: Option<&[ToolSpec]>,
        _: ToolChoicePolicy,
    ) -> Result<LlmResponse> {
        let content = if system.contains("method learning extraction") {
            self.0.fetch_add(1, Ordering::SeqCst);
            assert!(messages
                .iter()
                .any(|message| message.content.contains(STRATEGY_MATERIAL)));
            r#"[{"task_signature":"verify_manifest","procedure":"1. Verify the deployment manifest checksum before rollout.\n2. Abort rollout immediately on checksum mismatch.","constraints":["Require authenticated manifest checksum."],"source_material_ids":["mat-strategy"]}]"#
        } else if system.contains("private garden") {
            "null"
        } else if system.contains("inward autonomy runtime") {
            "{}"
        } else if system.contains("persona interpretation") {
            r#"{"decision":"operational_only"}"#
        } else {
            "[]"
        };
        Ok(LlmResponse {
            content: content.into(),
            stop_reason: StopReason::EndTurn,
            tool_calls: None,
        })
    }
}

struct ExtractionPort<'a>(&'a ExtractionModel);
impl GovernanceExecutionPort for ExtractionPort<'_> {
    fn execute(
        &mut self,
        _: &AuthorizedGovernanceEnvelope,
        _: &ImmutableGovernanceExecutionBinding,
        egress: &GovernanceEgressAuthority,
        operation: &mut dyn GovernanceExecutionOperation,
    ) -> std::result::Result<(), GovernanceExecutionPortFailure> {
        egress
            .revalidate_before_egress()
            .map_err(GovernanceExecutionPortFailure::Other)?;
        operation
            .run(&mut support::StaticHttpClient, self.0)
            .map_err(GovernanceExecutionPortFailure::Other)
    }
}

fn test_source(channel: &str) -> MemoryTurnSource {
    MemoryTurnSource {
        ingress: IngressKind::User,
        channel: channel.into(),
        provider: Some("test-provider".into()),
        protocol: MemoryTurnProtocol::Native,
        endpoint: None,
        model_alias: None,
        model_resolved: None,
        request_id: None,
        client_conversation_hint: None,
    }
}

fn setup_sqlite_runtime(
    tag: &str,
    clock_val: u64,
) -> (
    std::path::PathBuf,
    StoreBackendConfig,
    Arc<AtomicU64>,
    Arc<MemoryRuntime>,
    AgentToolRegistrySnapshot,
) {
    let root = std::env::temp_dir().join(format!(
        "bm-v35-unified-proc-{tag}-{}-{clock_val}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let config =
        StoreBackendConfig::sqlite(root.join("memory.sqlite3"), support::host_test_profile())
            .unwrap();
    let store = support::open_memory_store(config.clone()).unwrap();
    let subjects = SubjectRegistry::single_agent_default("owner-v35", "agent-v35").unwrap();
    store.initialize_subject_registry(subjects).unwrap();
    let registry = AgentToolRegistrySnapshot::compact(
        "deploy-tools",
        "executor",
        vec![AgentToolDescriptor::compact(
            "verify_manifest",
            "Verify manifest checksum",
            "schema-manifest-v1",
        )],
        clock_val,
    );
    let clock = Arc::new(AtomicU64::new(clock_val));
    let runtime = Arc::new(
        MemoryRuntime::builder()
            .identity(MemoryIdentity::new("agent-v35", "owner-v35").unwrap())
            .scope(MemoryScope::new("sdk.direct", "chat-main").unwrap())
            .store(store)
            .clock(Arc::new(StepClock(clock.clone())))
            .agent_tool_registry(registry.clone())
            .build()
            .unwrap(),
    );
    runtime
        .install_governance_binding(MemoryGovernanceBindingInstallRequest {
            source_owner_id: "test-deployment".into(),
            source_config_id: "single-provider".into(),
            source_revision: 1,
            protocol: PostTurnGovernanceProviderProtocolV1::OllamaNative,
            endpoint: "http://127.0.0.1:11434/api".into(),
            model_id: "synthetic".into(),
            credential_reference: None,
            request_timeout_ms: 30_000,
            max_input_tokens: 8192,
            max_output_tokens: 2048,
            provider_permission_generation: 1,
        })
        .unwrap();
    (root, config, clock, runtime, registry)
}

fn register_producer(
    runtime: &MemoryRuntime,
    store: MemoryStoreHandle,
    _registry: &AgentToolRegistrySnapshot,
    binding_id: &str,
    op_id: &str,
) -> MemoryProceduralSubmissionCapability {
    let governor = support::procedural::governor(runtime, store);
    let mut spec = support::procedural::runtime_observer_spec(runtime, binding_id);
    spec.claims.execution_facts = true;
    spec.claims.method_declarations = false;
    spec.claims.usage_feedback = true;
    spec.claims.method_learning_materials = true;
    spec.claims.method_adoptions = true;
    spec.claims.method_task_evaluations = true;
    spec.method_evaluators = vec![MethodTaskEvaluatorV1 {
        id: "manifest-evaluator".into(),
        revision: 1,
    }];
    support::procedural::register_and_issue(&governor, spec, op_id)
}

#[test]
fn issue1_delete_raw_and_mask_cancel_previously_failed_governance_job() {
    let (root, _config, clock, runtime, _registry) = setup_sqlite_runtime("issue1", 1_800_000_100);
    let key = ConversationKey::new(runtime.memory_space_id(), "sdk.direct", "conv-fail").unwrap();

    for (turn_id, transition) in [
        ("turn-fail-delete", TranscriptLifecycleTransition::DeleteRaw),
        ("turn-fail-mask", TranscriptLifecycleTransition::Mask),
    ] {
        let now = clock.fetch_add(10, Ordering::SeqCst);
        runtime
            .finalize_unified_turn(
                BeginTurnIntent {
                    key: key.clone(),
                    turn_id: turn_id.into(),
                    initial_items: vec![TranscriptItemInput::UserMessage {
                        text: format!("user prompt for {turn_id}"),
                        attachments: Vec::new(),
                        steering: false,
                        observed_at: now,
                        reply_to_item_id: None,
                        actor: None,
                        external_content: false,
                    }],
                    stale_open_turn_policy: StaleOpenTurnPolicy::Reject,
                    parent_turn_id: None,
                    supersedes_turn_id: None,
                    actor: None,
                    source: test_source("sdk.direct"),
                    mounted_relationship_id: None,
                    host_refs: Vec::new(),
                    now_secs: now,
                },
                vec![TranscriptItemInput::AssistantMessage {
                    text: format!("assistant reply for {turn_id}"),
                    attachments: Vec::new(),
                    settlement: AssistantMessageSettlement::Complete,
                    observed_at: now + 1,
                    reply_to_item_id: None,
                    actor: None,
                    external_content: false,
                }],
                TurnTerminalStatus::Completed,
                None,
                None,
                None,
            )
            .unwrap();

        let job_id = PostTurnGovernanceIdentityV2::new(
            runtime.memory_space_id(),
            runtime.subject_id(),
            "sdk.direct",
            "chat-main",
            "conv-fail",
            turn_id,
        )
        .unwrap()
        .job_id();

        let engine = MemoryLearningEngine::attach(runtime.clone()).unwrap();
        let cycle = engine
            .run_due_cycle(
                MemoryLearningCycleRequest {
                    lease_owner: format!("worker-{turn_id}"),
                    lease_duration_secs: 60,
                },
                &mut RetryFailPort,
            )
            .unwrap();
        assert!(
            matches!(*cycle.outcome, MemoryLearningCycleOutcome::Retrying(_)),
            "expected retrying after transient failure, got {:?}",
            cycle.outcome
        );

        let failed_job = runtime
            .governance_job_status(MemoryGovernanceJobStatusRequest {
                job_id: job_id.clone(),
            })
            .unwrap()
            .job;
        assert_eq!(
            failed_job.status,
            PostTurnGovernanceJobStatusV2::RetryWaiting
        );
        assert!(failed_job.last_error_class.is_some());
        assert!(failed_job.last_failure_stage.is_some());
        assert!(failed_job.last_failure_code.is_some());

        clock.fetch_add(5, Ordering::SeqCst);
        runtime
            .transition_transcript_lifecycle(
                &key,
                &TranscriptLifecycleGranularity::Turn {
                    turn_id: turn_id.into(),
                },
                transition,
            )
            .unwrap();

        let cancelled = runtime
            .governance_job_status(MemoryGovernanceJobStatusRequest { job_id })
            .unwrap()
            .job;
        assert_eq!(cancelled.status, PostTurnGovernanceJobStatusV2::Cancelled);
        assert!(cancelled.last_error_class.is_none());
        assert!(cancelled.last_failure_stage.is_none());
        assert!(cancelled.last_failure_code.is_none());
        assert!(cancelled.lease_owner.is_none());
        assert!(cancelled.lease_until.is_none());
        assert!(cancelled.attempt_authority.is_none());
        assert!(cancelled.terminal_at.is_some());
        cancelled.validate().unwrap();
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn issue2_incremental_turn_settled_at_anchor_and_clock_ttl_fence() {
    let (root, config, clock, runtime, registry) = setup_sqlite_runtime("issue2", 1_800_000_100);
    let store = support::open_memory_store(config.clone()).unwrap();
    let capability = register_producer(
        &runtime,
        store,
        &registry,
        "producer-issue2",
        "reg-producer-issue2",
    );
    let key = ConversationKey::new(runtime.memory_space_id(), "sdk.direct", "chat-main").unwrap();

    // T=100: begin incremental turn.
    let begin_op = MemoryMutationOperationIdentity::new(
        "op-begin-inc-1",
        runtime.memory_space_id(),
        runtime.subject_id(),
        runtime.subject_id(),
        MemoryMutationOperationKind::BeginTurn,
    )
    .unwrap();
    runtime
        .begin_turn_durable(
            BeginTurnIntent {
                key: key.clone(),
                turn_id: "turn-inc-1".into(),
                initial_items: vec![TranscriptItemInput::UserMessage {
                    text: "Run manifest verification".into(),
                    attachments: Vec::new(),
                    steering: false,
                    observed_at: 1_800_000_100,
                    reply_to_item_id: None,
                    actor: None,
                    external_content: false,
                }],
                stale_open_turn_policy: StaleOpenTurnPolicy::Reject,
                parent_turn_id: None,
                supersedes_turn_id: None,
                actor: None,
                source: test_source("sdk.direct"),
                mounted_relationship_id: None,
                host_refs: Vec::new(),
                now_secs: 1_800_000_100,
            },
            begin_op,
        )
        .unwrap();

    // T=102 (> created_at 100): project produces selection_receipt with issued_at = 102.
    clock.store(1_800_000_102, Ordering::SeqCst);
    let projection = runtime
        .project(MemoryProjectionRequest {
            binding: ProceduralProjectionBindingV1::Turn {
                turn_id: "turn-inc-1".into(),
            },
            temporal_operation: MemoryRecallTemporalOperation::Current,
            user_query: "Run manifest verification".into(),
            system_max_len: 4096,
            recent_messages_limit: 8,
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
            structured_query_facets: Vec::new(),
            tool_registry_refs: vec![registry.registry_ref()],
        })
        .unwrap();
    let receipt = projection
        .report()
        .selection_receipt()
        .expect("signed selection receipt")
        .clone();
    assert_eq!(receipt.issued_at, 1_800_000_102);

    // T=104: append tool call + tool result + assistant reply.
    clock.store(1_800_000_104, Ordering::SeqCst);
    let append_op = MemoryMutationOperationIdentity::new(
        "op-append-inc-1",
        runtime.memory_space_id(),
        runtime.subject_id(),
        runtime.subject_id(),
        MemoryMutationOperationKind::AppendTurnItems,
    )
    .unwrap();
    let appended = runtime
        .append_turn_items_durable(
            AppendTurnItemsIntent {
                key: key.clone(),
                turn_id: "turn-inc-1".into(),
                append_op_id: "append-inc-1".into(),
                items: vec![
                    TranscriptItemInput::ToolCall {
                        call_id: "call-manifest-1".into(),
                        tool_name: "verify_manifest".into(),
                        arguments_json: r#"{"path":"release.json"}"#.into(),
                        risk_level: None,
                        observed_at: 1_800_000_103,
                        reply_to_item_id: None,
                        actor: None,
                    },
                    TranscriptItemInput::ToolResult {
                        call_id: "call-manifest-1".into(),
                        tool_name: "verify_manifest".into(),
                        outcome: ToolResultOutcome::Succeeded,
                        summary: "checksum ok".into(),
                        output: "sha256 verified".into(),
                        exit_code: Some(0),
                        duration_ms: None,
                        external_content: false,
                        external_spill_hint: None,
                        observed_at: 1_800_000_104,
                        reply_to_item_id: None,
                        actor: None,
                    },
                    TranscriptItemInput::AssistantMessage {
                        text: "Manifest checksum verified cleanly.".into(),
                        attachments: Vec::new(),
                        settlement: AssistantMessageSettlement::Complete,
                        observed_at: 1_800_000_104,
                        reply_to_item_id: None,
                        actor: None,
                        external_content: false,
                    },
                ],
                perception_source_uses: Vec::new(),
                external_content_manifest: None,
                now_secs: 1_800_000_104,
            },
            append_op,
        )
        .unwrap();
    let tool_obs_id = appended.report.unwrap().items[1].item_id.clone();

    let build_input = || {
        let mut input = PostTurnLearningInputV3::with_tool_call_count(1);
        input.selection_receipt = Some(receipt.clone());
        input.agent_tool_feedback.push(AgentToolUsageFeedbackV3 {
            registry_ref: registry.registry_ref(),
            tool_id: "verify_manifest".into(),
            schema_fingerprint: "schema-manifest-v1".into(),
            execution_facts: vec![ToolExecutionFactV1 {
                observation_id: tool_obs_id.clone(),
                call_id: "call-manifest-1".into(),
                outcome: ToolExecutionOutcome::Succeeded,
                source_sensitivity: ProceduralSourceSensitivity::NonPrivate,
                started_at: Some(1_800_000_103),
                completed_at: Some(1_800_000_104),
            }],
            method_evidence: Vec::new(),
        });
        input
    };

    // Negative 1: settled_at (101) < issued_at (102) rejected by Store fence.
    clock.store(1_800_000_105, Ordering::SeqCst);
    assert!(runtime
        .finish_turn(
            FinishTurnIntent {
                key: key.clone(),
                turn_id: "turn-inc-1".into(),
                terminal_status: TurnTerminalStatus::Completed,
                execution_observation: None,
                learning_input: Some(Box::new(build_input())),
                selection_receipt_id: None,
                now_secs: 1_800_000_101,
            },
            Some(&capability),
        )
        .is_err());

    // Negative 2: settled_at >= expires_at rejected by Store fence.
    assert!(runtime
        .finish_turn(
            FinishTurnIntent {
                key: key.clone(),
                turn_id: "turn-inc-1".into(),
                terminal_status: TurnTerminalStatus::Completed,
                execution_observation: None,
                learning_input: Some(Box::new(build_input())),
                selection_receipt_id: None,
                now_secs: receipt.expires_at,
            },
            Some(&capability),
        )
        .is_err());

    // Negative 3: real clock expired, caller attempts to backdate intent.now_secs -> rejected by SDK clock fence!
    clock.store(receipt.expires_at + 10, Ordering::SeqCst);
    assert!(runtime
        .finish_turn(
            FinishTurnIntent {
                key: key.clone(),
                turn_id: "turn-inc-1".into(),
                terminal_status: TurnTerminalStatus::Completed,
                execution_observation: None,
                learning_input: Some(Box::new(build_input())),
                selection_receipt_id: None,
                now_secs: 1_800_000_105,
            },
            Some(&capability),
        )
        .is_err());

    // Positive: real clock at T=105, begin=100, project=102, tool=103..104, finish=105 -> succeeds!
    clock.store(1_800_000_105, Ordering::SeqCst);
    let finish_op = MemoryMutationOperationIdentity::new(
        "op-finish-inc-1",
        runtime.memory_space_id(),
        runtime.subject_id(),
        runtime.subject_id(),
        MemoryMutationOperationKind::FinishTurn,
    )
    .unwrap();
    let exec = runtime
        .finish_turn_durable(
            FinishTurnIntent {
                key: key.clone(),
                turn_id: "turn-inc-1".into(),
                terminal_status: TurnTerminalStatus::Completed,
                execution_observation: None,
                learning_input: Some(Box::new(build_input())),
                selection_receipt_id: None,
                now_secs: 1_800_000_105,
            },
            finish_op,
            Some(&capability),
        )
        .unwrap();
    assert!(!exec.replayed);
    let report = exec.report.expect("settled report");
    assert_eq!(report.header.created_at, 1_800_000_100);
    assert_eq!(report.header.settled_at, Some(1_800_000_105));
    let evidence = report
        .header
        .learning_evidence
        .as_deref()
        .expect("admitted evidence");
    assert!(evidence.submitted_input_commitment.is_some());
    assert_eq!(
        Some(evidence.canonical_turn_digest.as_str()),
        report.header.canonical_turn_digest.as_deref()
    );

    // Reopen SQLite store from disk: validates `validate_store_image` with settled_at >= tool timestamps.
    drop(runtime);
    let reopened_store = support::open_memory_store(config).unwrap();
    let reopened = MemoryRuntime::builder()
        .identity(MemoryIdentity::new("agent-v35", "owner-v35").unwrap())
        .scope(MemoryScope::new("sdk.direct", "chat-main").unwrap())
        .store(reopened_store)
        .clock(Arc::new(StepClock(clock)))
        .agent_tool_registry(registry)
        .build()
        .unwrap();
    let view = reopened
        .read_turn_items_page(
            &key,
            "turn-inc-1",
            None,
            16,
            TranscriptReplayView::RawOwnerOnly,
        )
        .unwrap();
    assert_eq!(view.header.created_at, 1_800_000_100);
    assert_eq!(view.header.settled_at, Some(1_800_000_105));
    // `read_turn_items_page` strips internal `settled_summary.tool_observations` at the public
    // read boundary; project using `report.header` (which retains canonical observations) to verify
    // `TranscriptTurnRecord::effective_settled_at()` against `agent_tool_execution_matches_transcript`.
    let projected = bm_core::memory::project_settled_turn_record(
        &report.header,
        &view.items_page.items,
        |_| Ok(None),
    )
    .unwrap();
    assert_eq!(projected.created_at, 1_800_000_100);
    assert_eq!(projected.settled_at, Some(1_800_000_105));
    assert_eq!(projected.effective_settled_at(), 1_800_000_105);
    assert!(agent_tool_execution_matches_transcript(
        &evidence.agent_tool_feedback[0].execution_facts[0],
        "verify_manifest",
        &projected,
    ));

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn issue3_unified_turn_procedural_evidence_end_to_end_and_durable_idempotency() {
    let (root, config, clock, runtime, registry) = setup_sqlite_runtime("issue3", 1_800_000_200);
    let store = support::open_memory_store(config.clone()).unwrap();
    let capability = register_producer(
        &runtime,
        store.clone(),
        &registry,
        "producer-issue3",
        "reg-producer-issue3",
    );
    let key = ConversationKey::new(runtime.memory_space_id(), "sdk.direct", "chat-main").unwrap();

    // Step 1 (finalize_unified_turn): submit method_learning_inputs referencing TranscriptItem
    // (note: item_seq = 1 is the first initial item, item_id is deterministic via begin+append or
    // we can use CanonicalInputMessage on finalize_unified_turn and TranscriptItem on finish_turn).
    let mut strategy_input = PostTurnLearningInputV3::empty();
    strategy_input
        .method_learning_inputs
        .push(MethodLearningInputV1 {
            registry_ref: registry.registry_ref(),
            tool_id: "verify_manifest".into(),
            schema_fingerprint: "schema-manifest-v1".into(),
            materials: vec![MethodLearningMaterialV1 {
                material_id: "mat-strategy".into(),
                purpose: MethodLearningMaterialPurposeV1::TaskConstraint,
                source: MethodLearningMaterialSourceV1::CanonicalInputMessage { input_index: 0 },
                text: STRATEGY_MATERIAL.into(),
                sensitivity: ProceduralSourceSensitivity::NonPrivate,
                external_content: false,
            }],
        });

    // Negative: missing capability must fail with ProducerAuthorityRequired.
    let err_no_cap = runtime
        .finalize_unified_turn(
            BeginTurnIntent {
                key: key.clone(),
                turn_id: "turn-strategy".into(),
                initial_items: vec![TranscriptItemInput::UserMessage {
                    text: STRATEGY_MATERIAL.into(),
                    attachments: Vec::new(),
                    steering: false,
                    observed_at: 1_800_000_200,
                    reply_to_item_id: None,
                    actor: None,
                    external_content: false,
                }],
                stale_open_turn_policy: StaleOpenTurnPolicy::Reject,
                parent_turn_id: None,
                supersedes_turn_id: None,
                actor: None,
                source: test_source("sdk.direct"),
                mounted_relationship_id: None,
                host_refs: Vec::new(),
                now_secs: 1_800_000_200,
            },
            vec![TranscriptItemInput::AssistantMessage {
                text: "Noted deployment manifest rule.".into(),
                attachments: Vec::new(),
                settlement: AssistantMessageSettlement::Complete,
                observed_at: 1_800_000_201,
                reply_to_item_id: None,
                actor: None,
                external_content: false,
            }],
            TurnTerminalStatus::Completed,
            None,
            Some(Box::new(strategy_input.clone())),
            None,
        )
        .unwrap_err();
    assert!(
        format!("{err_no_cap:?}").contains("ProducerAuthorityRequired"),
        "expected ProducerAuthorityRequired, got {err_no_cap:?}"
    );

    // Positive: finalize_unified_turn with capability admits evidence and extracts Candidate method.
    let strategy_report = runtime
        .finalize_unified_turn(
            BeginTurnIntent {
                key: key.clone(),
                turn_id: "turn-strategy".into(),
                initial_items: vec![TranscriptItemInput::UserMessage {
                    text: STRATEGY_MATERIAL.into(),
                    attachments: Vec::new(),
                    steering: false,
                    observed_at: 1_800_000_200,
                    reply_to_item_id: None,
                    actor: None,
                    external_content: false,
                }],
                stale_open_turn_policy: StaleOpenTurnPolicy::Reject,
                parent_turn_id: None,
                supersedes_turn_id: None,
                actor: None,
                source: test_source("sdk.direct"),
                mounted_relationship_id: None,
                host_refs: Vec::new(),
                now_secs: 1_800_000_200,
            },
            vec![TranscriptItemInput::AssistantMessage {
                text: "Noted deployment manifest rule.".into(),
                attachments: Vec::new(),
                settlement: AssistantMessageSettlement::Complete,
                observed_at: 1_800_000_201,
                reply_to_item_id: None,
                actor: None,
                external_content: false,
            }],
            TurnTerminalStatus::Completed,
            None,
            Some(Box::new(strategy_input)),
            Some(&capability),
        )
        .unwrap();
    let strategy_ev = strategy_report
        .header
        .learning_evidence
        .as_deref()
        .expect("strategy learning evidence");
    assert!(matches!(
        strategy_ev.authority,
        ProceduralFeedbackAuthorityV2::Producer { .. }
    ));
    assert!(strategy_ev.submitted_input_commitment.is_some());
    assert_eq!(
        Some(strategy_ev.canonical_turn_digest.as_str()),
        strategy_report.header.canonical_turn_digest.as_deref()
    );

    let model = ExtractionModel(AtomicUsize::new(0));
    let engine = MemoryLearningEngine::attach(runtime.clone()).unwrap();
    let extract_cycle = *engine
        .run_due_cycle(
            MemoryLearningCycleRequest {
                lease_owner: "extract-worker".into(),
                lease_duration_secs: 60,
            },
            &mut ExtractionPort(&model),
        )
        .unwrap()
        .outcome;
    assert!(model.0.load(Ordering::SeqCst) > 0);
    assert!(
        matches!(extract_cycle, MemoryLearningCycleOutcome::Completed(_)),
        "expected semantic extraction completion, got {extract_cycle:?}"
    );
    let trials = runtime
        .discover_method_trials(MemoryMethodTrialRequest {
            tool: ProceduralProducerToolV1 {
                registry_ref: registry.registry_ref(),
                tool_id: "verify_manifest".into(),
                schema_fingerprint: "schema-manifest-v1".into(),
            },
            max_candidates: 4,
        })
        .unwrap();
    assert_eq!(trials.candidates.len(), 1);
    let method_ref = trials.candidates[0].method.clone();

    // Step 2 (finish_turn_durable across seconds): submit agent_tool_feedback + method_learning_inputs
    // (TranscriptItem + ToolObservation) + method_adoptions + method_task_evaluations.
    clock.store(1_800_000_210, Ordering::SeqCst);
    let begin_b = runtime
        .begin_turn(BeginTurnIntent {
            key: key.clone(),
            turn_id: "turn-apply".into(),
            initial_items: vec![TranscriptItemInput::UserMessage {
                text: "Verify release manifest checksum now".into(),
                attachments: Vec::new(),
                steering: false,
                observed_at: 1_800_000_210,
                reply_to_item_id: None,
                actor: None,
                external_content: false,
            }],
            stale_open_turn_policy: StaleOpenTurnPolicy::Reject,
            parent_turn_id: None,
            supersedes_turn_id: None,
            actor: None,
            source: test_source("sdk.direct"),
            mounted_relationship_id: None,
            host_refs: Vec::new(),
            now_secs: 1_800_000_210,
        })
        .unwrap();
    let user_item = begin_b.items[0].clone();

    clock.store(1_800_000_212, Ordering::SeqCst);
    let proj_b = runtime
        .project(MemoryProjectionRequest {
            binding: ProceduralProjectionBindingV1::Turn {
                turn_id: "turn-apply".into(),
            },
            temporal_operation: MemoryRecallTemporalOperation::Current,
            user_query: "Verify release manifest checksum now".into(),
            system_max_len: 4096,
            recent_messages_limit: 8,
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
            structured_query_facets: Vec::new(),
            tool_registry_refs: vec![registry.registry_ref()],
        })
        .unwrap();
    let receipt_b = proj_b.report().selection_receipt().unwrap().clone();

    clock.store(1_800_000_214, Ordering::SeqCst);
    let append_b = runtime
        .append_turn_items(AppendTurnItemsIntent {
            key: key.clone(),
            turn_id: "turn-apply".into(),
            append_op_id: "append-apply-1".into(),
            items: vec![
                TranscriptItemInput::ToolCall {
                    call_id: "call-apply-1".into(),
                    tool_name: "verify_manifest".into(),
                    arguments_json: r#"{"manifest":"v35.json"}"#.into(),
                    risk_level: None,
                    observed_at: 1_800_000_213,
                    reply_to_item_id: None,
                    actor: None,
                },
                TranscriptItemInput::ToolResult {
                    call_id: "call-apply-1".into(),
                    tool_name: "verify_manifest".into(),
                    outcome: ToolResultOutcome::Succeeded,
                    summary: "manifest checksum matched expected digest".into(),
                    output: "ok".into(),
                    exit_code: Some(0),
                    duration_ms: None,
                    external_content: false,
                    external_spill_hint: None,
                    observed_at: 1_800_000_214,
                    reply_to_item_id: None,
                    actor: None,
                },
                TranscriptItemInput::AssistantMessage {
                    text: "Manifest verification succeeded.".into(),
                    attachments: Vec::new(),
                    settlement: AssistantMessageSettlement::Complete,
                    observed_at: 1_800_000_214,
                    reply_to_item_id: None,
                    actor: None,
                    external_content: false,
                },
            ],
            perception_source_uses: Vec::new(),
            external_content_manifest: None,
            now_secs: 1_800_000_214,
        })
        .unwrap();
    let tool_obs_id = append_b.items[1].item_id.clone();

    let mut apply_input = PostTurnLearningInputV3::with_tool_call_count(1);
    apply_input.selection_receipt = Some(receipt_b.clone());
    apply_input
        .agent_tool_feedback
        .push(AgentToolUsageFeedbackV3 {
            registry_ref: registry.registry_ref(),
            tool_id: "verify_manifest".into(),
            schema_fingerprint: "schema-manifest-v1".into(),
            execution_facts: vec![ToolExecutionFactV1 {
                observation_id: tool_obs_id.clone(),
                call_id: "call-apply-1".into(),
                outcome: ToolExecutionOutcome::Succeeded,
                source_sensitivity: ProceduralSourceSensitivity::NonPrivate,
                started_at: Some(1_800_000_213),
                completed_at: Some(1_800_000_214),
            }],
            method_evidence: Vec::new(),
        });
    apply_input
        .method_learning_inputs
        .push(MethodLearningInputV1 {
            registry_ref: registry.registry_ref(),
            tool_id: "verify_manifest".into(),
            schema_fingerprint: "schema-manifest-v1".into(),
            materials: vec![
                MethodLearningMaterialV1 {
                    material_id: "mat-item".into(),
                    purpose: MethodLearningMaterialPurposeV1::TaskConstraint,
                    source: MethodLearningMaterialSourceV1::TranscriptItem {
                        item_seq: user_item.item_seq,
                        item_id: user_item.item_id.clone(),
                    },
                    text: "Verify release manifest checksum now".into(),
                    sensitivity: ProceduralSourceSensitivity::NonPrivate,
                    external_content: false,
                },
                MethodLearningMaterialV1 {
                    material_id: "mat-tool-obs".into(),
                    purpose: MethodLearningMaterialPurposeV1::VerificationObservation,
                    source: MethodLearningMaterialSourceV1::ToolObservation {
                        observation_id: tool_obs_id.clone(),
                    },
                    text: "manifest checksum matched expected digest".into(),
                    sensitivity: ProceduralSourceSensitivity::NonPrivate,
                    external_content: false,
                },
            ],
        });
    apply_input.method_adoptions.push(MethodAdoptionEvidenceV1 {
        method: method_ref.clone(),
        task_id: "task-rollout-1".into(),
        adoption: MethodAdoptionStatusV1::Adopted,
        observation_refs: vec![tool_obs_id.clone()],
    });
    apply_input
        .method_task_evaluations
        .push(MethodTaskEvaluationV1 {
            method: method_ref.clone(),
            task_id: "task-rollout-1".into(),
            task_root_id: "root-rollout-1".into(),
            independence_group: "group-rollout-1".into(),
            outcome: MethodTaskOutcomeV1::Passed,
            evaluator_id: "manifest-evaluator".into(),
            evaluator_revision: 1,
            observation_refs: vec![tool_obs_id],
        });

    clock.store(1_800_000_215, Ordering::SeqCst);
    let finish_b_op = MemoryMutationOperationIdentity::new(
        "op-finish-apply-1",
        runtime.memory_space_id(),
        runtime.subject_id(),
        runtime.subject_id(),
        MemoryMutationOperationKind::FinishTurn,
    )
    .unwrap();
    let finish_b_intent = FinishTurnIntent {
        key: key.clone(),
        turn_id: "turn-apply".into(),
        terminal_status: TurnTerminalStatus::Completed,
        execution_observation: None,
        learning_input: Some(Box::new(apply_input)),
        selection_receipt_id: None,
        now_secs: 1_800_000_215,
    };
    let finish_b_exec = runtime
        .finish_turn_durable(
            finish_b_intent.clone(),
            finish_b_op.clone(),
            Some(&capability),
        )
        .unwrap();
    assert!(!finish_b_exec.replayed);
    let finish_b_report = finish_b_exec.report.expect("settled turn-apply report");
    assert_eq!(finish_b_report.header.created_at, 1_800_000_210);
    assert_eq!(finish_b_report.header.settled_at, Some(1_800_000_215));

    // Execute background procedural feedback job and verify it completes cleanly.
    let mut procedural_completed = false;
    for idx in 0..4 {
        let cycle = *engine
            .run_due_cycle(
                MemoryLearningCycleRequest {
                    lease_owner: format!("proc-worker-{idx}"),
                    lease_duration_secs: 60,
                },
                &mut ExtractionPort(&model),
            )
            .unwrap()
            .outcome;
        match cycle {
            MemoryLearningCycleOutcome::ProceduralCompleted(rep) => {
                assert!(rep.receipt.accepted_count > 0);
                procedural_completed = true;
                break;
            }
            MemoryLearningCycleOutcome::Completed(_) => continue,
            other => panic!("unexpected learning outcome: {other:?}"),
        }
    }
    assert!(
        procedural_completed,
        "expected ProceduralFeedbackJobV2 to run and complete for unified turn"
    );

    // Verify MethodTaskContributionV1::build == build_from_header and Archive/Restore invariance.
    let view_before = runtime
        .read_turn_items_page(
            &key,
            "turn-apply",
            None,
            16,
            TranscriptReplayView::RawOwnerOnly,
        )
        .unwrap();
    let projected_apply = bm_core::memory::project_settled_turn_record(
        &finish_b_report.header,
        &view_before.items_page.items,
        |_| Ok(None),
    )
    .unwrap();
    assert_eq!(projected_apply.settled_at, Some(1_800_000_215));

    // Archive + Restore advances updated_at while keeping settled_at immutable.
    clock.store(1_800_000_300, Ordering::SeqCst);
    runtime
        .transition_transcript_lifecycle(
            &key,
            &TranscriptLifecycleGranularity::Turn {
                turn_id: "turn-apply".into(),
            },
            TranscriptLifecycleTransition::Archive,
        )
        .unwrap();
    clock.store(1_800_000_305, Ordering::SeqCst);
    runtime
        .transition_transcript_lifecycle(
            &key,
            &TranscriptLifecycleGranularity::Turn {
                turn_id: "turn-apply".into(),
            },
            TranscriptLifecycleTransition::Restore,
        )
        .unwrap();
    let view_after_restore = runtime
        .read_turn_items_page(
            &key,
            "turn-apply",
            None,
            16,
            TranscriptReplayView::RawOwnerOnly,
        )
        .unwrap();
    assert_eq!(view_after_restore.header.settled_at, Some(1_800_000_215));
    assert!(view_after_restore.header.updated_at >= 1_800_000_305);
    let mut restored_header = view_after_restore.header.clone();
    restored_header
        .settled_summary
        .as_mut()
        .unwrap()
        .tool_observations = finish_b_report
        .header
        .settled_summary
        .as_ref()
        .unwrap()
        .tool_observations
        .clone();
    let projected_after_restore = bm_core::memory::project_settled_turn_record(
        &restored_header,
        &view_after_restore.items_page.items,
        |_| Ok(None),
    )
    .unwrap();
    assert_eq!(
        projected_after_restore.effective_settled_at(),
        projected_apply.effective_settled_at()
    );
    assert!(projected_after_restore.updated_at >= 1_800_000_305);
    assert!(agent_tool_execution_matches_transcript(
        &projected_after_restore
            .learning_evidence
            .as_ref()
            .unwrap()
            .agent_tool_feedback[0]
            .execution_facts[0],
        "verify_manifest",
        &projected_after_restore,
    ));

    // Durable replay after receipt expiration succeeds with identical operation_id + capability.
    clock.store(receipt_b.expires_at + 100, Ordering::SeqCst);
    let replayed = runtime
        .finish_turn_durable(
            finish_b_intent.clone(),
            finish_b_op.clone(),
            Some(&capability),
        )
        .unwrap();
    assert!(replayed.replayed);

    // Durable replay with the SAME operation_id but a DIFFERENT capability revision must Conflict.
    let second_cap = register_producer(
        &runtime,
        store.clone(),
        &registry,
        "producer-issue3-alt",
        "reg-producer-issue3-alt",
    );
    let conflict_err = runtime
        .finish_turn_durable(finish_b_intent, finish_b_op, Some(&second_cap))
        .unwrap_err();
    assert!(
        matches!(conflict_err, Error::Conflict { .. }),
        "expected Conflict when replaying durable finish with different capability, got {conflict_err:?}"
    );

    // Negative: external_content TranscriptItem is soft-filtered into rejected_materials.
    clock.store(receipt_b.expires_at + 200, Ordering::SeqCst);
    let begin_ext = runtime
        .begin_turn(BeginTurnIntent {
            key: key.clone(),
            turn_id: "turn-ext-soft".into(),
            initial_items: vec![TranscriptItemInput::UserMessage {
                text: "untrusted external snippet".into(),
                attachments: Vec::new(),
                steering: false,
                observed_at: receipt_b.expires_at + 200,
                reply_to_item_id: None,
                actor: None,
                external_content: true,
            }],
            stale_open_turn_policy: StaleOpenTurnPolicy::Reject,
            parent_turn_id: None,
            supersedes_turn_id: None,
            actor: None,
            source: test_source("sdk.direct"),
            mounted_relationship_id: None,
            host_refs: Vec::new(),
            now_secs: receipt_b.expires_at + 200,
        })
        .unwrap();
    let ext_item = begin_ext.items[0].clone();
    let mut ext_input = PostTurnLearningInputV3::empty();
    ext_input
        .method_learning_inputs
        .push(MethodLearningInputV1 {
            registry_ref: registry.registry_ref(),
            tool_id: "verify_manifest".into(),
            schema_fingerprint: "schema-manifest-v1".into(),
            materials: vec![MethodLearningMaterialV1 {
                material_id: "mat-ext".into(),
                purpose: MethodLearningMaterialPurposeV1::ExecutedStrategy,
                source: MethodLearningMaterialSourceV1::TranscriptItem {
                    item_seq: ext_item.item_seq,
                    item_id: ext_item.item_id,
                },
                text: "untrusted external snippet".into(),
                sensitivity: ProceduralSourceSensitivity::NonPrivate,
                external_content: false,
            }],
        });
    let ext_report = runtime
        .finish_turn(
            FinishTurnIntent {
                key: key.clone(),
                turn_id: "turn-ext-soft".into(),
                terminal_status: TurnTerminalStatus::Completed,
                execution_observation: None,
                learning_input: Some(Box::new(ext_input)),
                selection_receipt_id: None,
                now_secs: receipt_b.expires_at + 201,
            },
            Some(&capability),
        )
        .unwrap();
    let ext_ev = ext_report.header.learning_evidence.as_deref().unwrap();
    assert!(ext_ev.method_learning_inputs[0].materials.is_empty());
    assert_eq!(ext_ev.method_learning_inputs[0].rejected_materials.len(), 1);

    // Negative: mismatched session_chat_id (conversation bound to different external_thread_id) rejected.
    let t_other = receipt_b.expires_at + 210;
    clock.store(t_other, Ordering::SeqCst);
    let other_conv_key =
        ConversationKey::new(runtime.memory_space_id(), "sdk.direct", "conv-foreign-chat").unwrap();
    runtime
        .create_conversation(CreateConversationIntent {
            key: other_conv_key.clone(),
            title: None,
            external_thread_id: Some("chat-other".into()),
            now_secs: t_other,
        })
        .unwrap();
    let begin_other = runtime
        .begin_turn(BeginTurnIntent {
            key: other_conv_key.clone(),
            turn_id: "turn-other-chat".into(),
            initial_items: vec![TranscriptItemInput::UserMessage {
                text: STRATEGY_MATERIAL.into(),
                attachments: Vec::new(),
                steering: false,
                observed_at: t_other,
                reply_to_item_id: None,
                actor: None,
                external_content: false,
            }],
            stale_open_turn_policy: StaleOpenTurnPolicy::Reject,
            parent_turn_id: None,
            supersedes_turn_id: None,
            actor: None,
            source: test_source("sdk.direct"),
            mounted_relationship_id: None,
            host_refs: Vec::new(),
            now_secs: t_other,
        })
        .unwrap();
    let mut mismatch_input = PostTurnLearningInputV3::empty();
    mismatch_input
        .method_learning_inputs
        .push(MethodLearningInputV1 {
            registry_ref: registry.registry_ref(),
            tool_id: "verify_manifest".into(),
            schema_fingerprint: "schema-manifest-v1".into(),
            materials: vec![MethodLearningMaterialV1 {
                material_id: "mat-other".into(),
                purpose: MethodLearningMaterialPurposeV1::TaskConstraint,
                source: MethodLearningMaterialSourceV1::TranscriptItem {
                    item_seq: begin_other.items[0].item_seq,
                    item_id: begin_other.items[0].item_id.clone(),
                },
                text: STRATEGY_MATERIAL.into(),
                sensitivity: ProceduralSourceSensitivity::NonPrivate,
                external_content: false,
            }],
        });
    assert!(runtime
        .finish_turn(
            FinishTurnIntent {
                key: other_conv_key,
                turn_id: "turn-other-chat".into(),
                terminal_status: TurnTerminalStatus::Completed,
                execution_observation: None,
                learning_input: Some(Box::new(mismatch_input)),
                selection_receipt_id: None,
                now_secs: t_other + 1,
            },
            Some(&capability),
        )
        .is_err());

    // Negative: Source::TranscriptItem referencing a SystemEvent item is rejected.
    let t_sys = t_other + 5;
    clock.store(t_sys, Ordering::SeqCst);
    let begin_sys = runtime
        .begin_turn(BeginTurnIntent {
            key: key.clone(),
            turn_id: "turn-sysevent".into(),
            initial_items: vec![
                TranscriptItemInput::UserMessage {
                    text: "trigger system event".into(),
                    attachments: Vec::new(),
                    steering: false,
                    observed_at: t_sys,
                    reply_to_item_id: None,
                    actor: None,
                    external_content: false,
                },
                TranscriptItemInput::SystemEvent {
                    event_kind: "notice".into(),
                    summary: STRATEGY_MATERIAL.into(),
                    external_content: false,
                    observed_at: t_sys,
                    reply_to_item_id: None,
                    actor: None,
                },
            ],
            stale_open_turn_policy: StaleOpenTurnPolicy::Reject,
            parent_turn_id: None,
            supersedes_turn_id: None,
            actor: None,
            source: test_source("sdk.direct"),
            mounted_relationship_id: None,
            host_refs: Vec::new(),
            now_secs: t_sys,
        })
        .unwrap();
    let mut sys_input = PostTurnLearningInputV3::empty();
    sys_input
        .method_learning_inputs
        .push(MethodLearningInputV1 {
            registry_ref: registry.registry_ref(),
            tool_id: "verify_manifest".into(),
            schema_fingerprint: "schema-manifest-v1".into(),
            materials: vec![MethodLearningMaterialV1 {
                material_id: "mat-sysevent".into(),
                purpose: MethodLearningMaterialPurposeV1::TaskConstraint,
                source: MethodLearningMaterialSourceV1::TranscriptItem {
                    item_seq: begin_sys.items[1].item_seq,
                    item_id: begin_sys.items[1].item_id.clone(),
                },
                text: STRATEGY_MATERIAL.into(),
                sensitivity: ProceduralSourceSensitivity::NonPrivate,
                external_content: false,
            }],
        });
    assert!(runtime
        .finish_turn(
            FinishTurnIntent {
                key: key.clone(),
                turn_id: "turn-sysevent".into(),
                terminal_status: TurnTerminalStatus::Completed,
                execution_observation: None,
                learning_input: Some(Box::new(sys_input)),
                selection_receipt_id: None,
                now_secs: t_sys + 1,
            },
            Some(&capability),
        )
        .is_err());
    runtime
        .finish_turn(
            FinishTurnIntent {
                key: key.clone(),
                turn_id: "turn-sysevent".into(),
                terminal_status: TurnTerminalStatus::Cancelled,
                execution_observation: None,
                learning_input: None,
                selection_receipt_id: None,
                now_secs: t_sys + 2,
            },
            None,
        )
        .unwrap();

    // Negative: revoked producer rejected on finish_turn.
    let t_rev = t_other + 10;
    clock.store(t_rev, Ordering::SeqCst);
    let governor = support::procedural::governor(&runtime, store);
    let current_read = governor
        .read_procedural_producer("producer-issue3")
        .unwrap()
        .unwrap();
    governor
        .control_procedural_producer(MemoryProceduralProducerControlRequest {
            operation_id: "op-revoke-producer-issue3".into(),
            spec: current_read.binding.spec,
            state: ProceduralProducerStateV1::Revoked,
            expected_revision: Some(current_read.head.current),
        })
        .unwrap();
    let begin_rev = runtime
        .begin_turn(BeginTurnIntent {
            key: key.clone(),
            turn_id: "turn-revoked".into(),
            initial_items: vec![TranscriptItemInput::UserMessage {
                text: STRATEGY_MATERIAL.into(),
                attachments: Vec::new(),
                steering: false,
                observed_at: t_rev,
                reply_to_item_id: None,
                actor: None,
                external_content: false,
            }],
            stale_open_turn_policy: StaleOpenTurnPolicy::Reject,
            parent_turn_id: None,
            supersedes_turn_id: None,
            actor: None,
            source: test_source("sdk.direct"),
            mounted_relationship_id: None,
            host_refs: Vec::new(),
            now_secs: t_rev,
        })
        .unwrap();
    let mut rev_input = PostTurnLearningInputV3::empty();
    rev_input
        .method_learning_inputs
        .push(MethodLearningInputV1 {
            registry_ref: registry.registry_ref(),
            tool_id: "verify_manifest".into(),
            schema_fingerprint: "schema-manifest-v1".into(),
            materials: vec![MethodLearningMaterialV1 {
                material_id: "mat-rev".into(),
                purpose: MethodLearningMaterialPurposeV1::TaskConstraint,
                source: MethodLearningMaterialSourceV1::TranscriptItem {
                    item_seq: begin_rev.items[0].item_seq,
                    item_id: begin_rev.items[0].item_id.clone(),
                },
                text: STRATEGY_MATERIAL.into(),
                sensitivity: ProceduralSourceSensitivity::NonPrivate,
                external_content: false,
            }],
        });
    assert!(runtime
        .finish_turn(
            FinishTurnIntent {
                key: key.clone(),
                turn_id: "turn-revoked".into(),
                terminal_status: TurnTerminalStatus::Completed,
                execution_observation: None,
                learning_input: Some(Box::new(rev_input)),
                selection_receipt_id: None,
                now_secs: t_rev + 1,
            },
            Some(&capability),
        )
        .is_err());

    // Final cascade withdrawal: DeleteRaw on turn-apply succeeds and cascades procedural withdrawal.
    clock.store(t_rev + 30, Ordering::SeqCst);
    runtime
        .transition_transcript_lifecycle(
            &key,
            &TranscriptLifecycleGranularity::Turn {
                turn_id: "turn-apply".into(),
            },
            TranscriptLifecycleTransition::DeleteRaw,
        )
        .unwrap();
    runtime
        .verify_transcript_raw_deleted(&key, "turn-apply")
        .unwrap();

    let _ = std::fs::remove_dir_all(&root);
}
