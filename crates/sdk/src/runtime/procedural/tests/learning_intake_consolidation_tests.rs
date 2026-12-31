use std::sync::atomic::{AtomicU64, Ordering};

use super::*;

struct AtomicClock(Arc<AtomicU64>);

impl crate::MemoryClock for AtomicClock {
    fn now_secs(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}

fn runtime_with_clock_and_tool_state(
    platform: &StorePlatform,
    actor: &str,
    clock: Arc<AtomicU64>,
    tool_disabled: bool,
) -> MemoryRuntime {
    let mut scope =
        SubjectScopedRuntime::single_agent_default("pfi2-owner", "pfi2-agent", None).unwrap();
    scope.actor_subject_id = actor.into();
    let mut tool = bm_core::skills::AgentToolDescriptor::compact("extract", "Extract", "schema-a");
    tool.disabled = tool_disabled;
    let reg = AgentToolRegistrySnapshot::compact("pfi2-tools", "host", vec![tool], 1_800_000_000);
    MemoryRuntime::builder()
        .identity(MemoryIdentity::new("pfi2-agent", "pfi2-owner").unwrap())
        .scope(MemoryScope::new("sdk.direct", "pfi2-chat").unwrap())
        .scoped_runtime(scope)
        .store(crate::MemoryStoreHandle::from_platform(platform.clone()))
        .clock(Arc::new(AtomicClock(clock)))
        .capability_policy(MemoryCapabilityPolicy::strict_profile())
        .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
        .space_knowledge_write_allowed(true)
        .agent_tool_registry(reg)
        .build()
        .unwrap()
}

#[test]
fn legacy_idempotent_replay_succeeds_after_receipt_ttl_expiry_and_tool_disable() {
    let platform = platform();
    let clock = Arc::new(AtomicU64::new(1_800_000_000));
    let governor = runtime_with_clock_and_tool_state(
        &platform,
        &system_governor_subject_id("pfi2-owner"),
        clock.clone(),
        false,
    );
    let memory = runtime_with_clock_and_tool_state(
        &platform,
        &default_agent_subject_id("pfi2-agent"),
        clock.clone(),
        false,
    );
    let registered = grant(&governor);
    let capability = governor
        .procedural_submission_capability(&registered.binding.revision_ref().unwrap())
        .unwrap();

    let projection = memory
        .project(crate::MemoryProjectionRequest {
            binding: ProceduralProjectionBindingV1::Turn {
                turn_id: "replay-after-expiry".into(),
            },
            temporal_operation: crate::MemoryRecallTemporalOperation::Current,
            user_query: "synthetic extraction".into(),
            system_max_len: 4096,
            recent_messages_limit: 8,
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
            structured_query_facets: Vec::new(),
            tool_registry_refs: vec![registry().registry_ref()],
        })
        .unwrap();
    let receipt = projection
        .report()
        .selection_receipt()
        .expect("signed selection receipt")
        .clone();

    let mut req = request(&memory, "replay-after-expiry");
    req.learning.selection_receipt = Some(receipt.clone());

    let first = memory
        .finalize_turn_with_procedural_evidence(&capability, req.clone())
        .expect("initial finalize succeeds");
    assert_eq!(
        first.transcript_commit.as_ref().unwrap().turn_id,
        "replay-after-expiry"
    );

    // Advance past the 24h (86_400s) receipt TTL and disable the tool in a fresh runtime.
    clock.store(1_800_090_000, Ordering::SeqCst);
    let disabled_runtime = runtime_with_clock_and_tool_state(
        &platform,
        &default_agent_subject_id("pfi2-agent"),
        clock.clone(),
        true,
    );
    let replay = disabled_runtime
        .finalize_turn_with_procedural_evidence(&capability, req.clone())
        .expect("idempotent replay of settled turn must precede TTL and tool-enabled checks");
    assert_eq!(
        replay.transcript_commit.as_ref().unwrap().turn_id,
        "replay-after-expiry"
    );

    // A brand-new turn with the expired receipt or disabled tool must still be rejected.
    let mut fresh = request(&disabled_runtime, "brand-new-after-expiry");
    fresh.learning.selection_receipt = Some(receipt);
    assert!(disabled_runtime
        .finalize_turn_with_procedural_evidence(&capability, fresh)
        .is_err());
}

#[test]
fn v32_and_legacy_admit_identical_learning_evidence_on_equivalent_input() {
    let platform = platform();
    let clock = Arc::new(AtomicU64::new(1_800_000_000));
    let governor = runtime_with_clock_and_tool_state(
        &platform,
        &system_governor_subject_id("pfi2-owner"),
        clock.clone(),
        false,
    );
    let memory = runtime_with_clock_and_tool_state(
        &platform,
        &default_agent_subject_id("pfi2-agent"),
        clock.clone(),
        false,
    );
    let registered = grant(&governor);
    let mut spec = registered.binding.spec.clone();
    spec.claims.method_learning_materials = true;
    let revised = governor
        .control_procedural_producer(crate::MemoryProceduralProducerControlRequest {
            operation_id: "grant-v32-and-legacy-parity".into(),
            expected_revision: Some(registered.binding.revision_ref().unwrap()),
            state: ProceduralProducerStateV1::Active,
            spec,
        })
        .unwrap();
    let capability = governor
        .procedural_submission_capability(&revised.binding.revision_ref().unwrap())
        .unwrap();

    let key = ConversationKey::new(memory.memory_space_id(), "sdk.direct", "pfi2-chat").unwrap();
    let summary = "Executor compared the received checksum with the expected checksum.";
    let source = MemoryTurnSource {
        ingress: IngressKind::User,
        channel: "sdk.direct".into(),
        provider: None,
        protocol: MemoryTurnProtocol::Native,
        endpoint: None,
        model_alias: None,
        model_resolved: None,
        request_id: None,
        client_conversation_hint: None,
    };

    memory
        .begin_turn(crate::BeginTurnIntent {
            key: key.clone(),
            turn_id: "turn-parity-v32".into(),
            initial_items: vec![crate::TranscriptItemInput::UserMessage {
                text: "Run checksum verification".into(),
                attachments: Vec::new(),
                steering: false,
                observed_at: 1_800_000_000,
                reply_to_item_id: None,
                actor: None,
                external_content: false,
            }],
            stale_open_turn_policy: crate::StaleOpenTurnPolicy::Reject,
            parent_turn_id: None,
            supersedes_turn_id: None,
            actor: None,
            source,
            mounted_relationship_id: None,
            host_refs: Vec::new(),
            now_secs: 1_800_000_000,
        })
        .expect("begin v32 turn");

    let appended = memory
        .append_turn_items(crate::AppendTurnItemsIntent {
            key: key.clone(),
            turn_id: "turn-parity-v32".into(),
            append_op_id: "append-parity".into(),
            items: vec![
                crate::TranscriptItemInput::ToolCall {
                    call_id: "call-parity".into(),
                    tool_name: "extract".into(),
                    arguments_json: "{}".into(),
                    risk_level: None,
                    observed_at: 1_800_000_000,
                    reply_to_item_id: None,
                    actor: None,
                },
                crate::TranscriptItemInput::ToolResult {
                    call_id: "call-parity".into(),
                    tool_name: "extract".into(),
                    outcome: bm_core::memory::ToolResultOutcome::Succeeded,
                    summary: summary.into(),
                    output: "checksum verified".into(),
                    exit_code: Some(0),
                    duration_ms: None,
                    external_content: false,
                    external_spill_hint: None,
                    observed_at: 1_800_000_000,
                    reply_to_item_id: None,
                    actor: None,
                },
                crate::TranscriptItemInput::AssistantMessage {
                    text: "Verified checksum cleanly.".into(),
                    attachments: Vec::new(),
                    settlement: AssistantMessageSettlement::Complete,
                    observed_at: 1_800_000_000,
                    reply_to_item_id: None,
                    actor: None,
                    external_content: false,
                },
            ],
            perception_source_uses: Vec::new(),
            external_content_manifest: None,
            now_secs: 1_800_000_000,
        })
        .expect("append v32 items");
    let obs_id = appended.items[1].item_id.clone();

    let learning = PostTurnLearningInputV3 {
        tool_call_count: 1,
        agent_tool_feedback: vec![AgentToolUsageFeedbackV3 {
            registry_ref: registry().registry_ref(),
            tool_id: "extract".into(),
            schema_fingerprint: "schema-a".into(),
            execution_facts: vec![ToolExecutionFactV1 {
                observation_id: obs_id.clone(),
                call_id: "call-parity".into(),
                outcome: ToolExecutionOutcome::Succeeded,
                source_sensitivity: ProceduralSourceSensitivity::NonPrivate,
                started_at: Some(1_800_000_000),
                completed_at: Some(1_800_000_000),
            }],
            method_evidence: Vec::new(),
        }],
        method_learning_inputs: vec![MethodLearningInputV1 {
            registry_ref: registry().registry_ref(),
            tool_id: "extract".into(),
            schema_fingerprint: "schema-a".into(),
            materials: vec![MethodLearningMaterialV1 {
                material_id: "mat-checksum".into(),
                purpose: MethodLearningMaterialPurposeV1::VerificationObservation,
                source: MethodLearningMaterialSourceV1::ToolObservation {
                    observation_id: obs_id.clone(),
                },
                text: summary.into(),
                sensitivity: ProceduralSourceSensitivity::NonPrivate,
                external_content: false,
            }],
        }],
        ..PostTurnLearningInputV3::empty()
    };

    memory
        .finish_turn(
            crate::FinishTurnIntent {
                key: key.clone(),
                turn_id: "turn-parity-v32".into(),
                terminal_status: TurnTerminalStatus::Completed,
                execution_observation: None,
                learning_input: Some(Box::new(learning.clone())),
                selection_receipt_id: None,
                now_secs: 1_800_000_000,
            },
            Some(&capability),
        )
        .expect("finish v32 turn");

    let turn_header = memory
        .config
        .platform
        .conversation_transcript_store()
        .get_turn(&key, memory.subject_id(), "turn-parity-v32")
        .unwrap()
        .expect("settled v32 turn");
    let v32_evidence = turn_header
        .learning_evidence
        .expect("v32 admitted learning evidence");

    let mut legacy_req = request(&memory, "turn-parity-legacy");
    legacy_req.turn.tool_observations = vec![ToolObservationDigest {
        observation_id: obs_id,
        call_id: "call-parity".into(),
        tool_name: "extract".into(),
        summary: summary.into(),
        external_content: false,
    }];
    legacy_req.learning = learning;

    let verified = memory
        .verified_procedural_submission_capability(&capability)
        .unwrap();
    let producer_ctx = memory
        .procedural_submission_context_from_verified(&verified)
        .unwrap();
    let (legacy_evidence, _) = memory
        .build_post_turn_learning_evidence_with_sources(&legacy_req, Some(&producer_ctx))
        .expect("legacy admission succeeds");

    assert_eq!(
        v32_evidence.tool_call_count,
        legacy_evidence.tool_call_count
    );
    assert_eq!(
        v32_evidence.agent_tool_feedback,
        legacy_evidence.agent_tool_feedback
    );
    assert_eq!(
        v32_evidence.method_learning_inputs,
        legacy_evidence.method_learning_inputs
    );
    assert_eq!(v32_evidence.authority, legacy_evidence.authority);
}

#[test]
fn dual_error_precedence_preserves_v32_receipt_first_and_legacy_producer_first() {
    let platform = platform();
    let clock = Arc::new(AtomicU64::new(1_800_000_000));
    let memory = runtime_with_clock_and_tool_state(
        &platform,
        &default_agent_subject_id("pfi2-agent"),
        clock.clone(),
        false,
    );

    let projection = memory
        .project(crate::MemoryProjectionRequest {
            binding: ProceduralProjectionBindingV1::Turn {
                turn_id: "dual-err-turn".into(),
            },
            temporal_operation: crate::MemoryRecallTemporalOperation::Current,
            user_query: "synthetic extraction".into(),
            system_max_len: 4096,
            recent_messages_limit: 8,
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
            structured_query_facets: Vec::new(),
            tool_registry_refs: vec![registry().registry_ref()],
        })
        .unwrap();
    let mut forged_receipt = projection
        .report()
        .selection_receipt()
        .expect("signed selection receipt")
        .clone();
    forged_receipt.signing_key_id = "forged-key".into();

    // Legacy path with BOTH forged receipt AND missing producer must report ProducerAuthorityRequired first.
    let mut legacy_req = request(&memory, "dual-err-turn");
    legacy_req.learning.selection_receipt = Some(forged_receipt.clone());
    let legacy_err = memory
        .build_post_turn_learning_evidence_with_sources(&legacy_req, None)
        .expect_err("legacy dual error must fail");
    assert!(
        format!("{legacy_err:?}").contains("ProducerAuthorityRequired"),
        "legacy path must check producer before receipt, got: {legacy_err:?}"
    );

    // v32 path with BOTH forged receipt AND missing producer must report ReceiptInvalid first.
    let key = ConversationKey::new(memory.memory_space_id(), "sdk.direct", "pfi2-chat").unwrap();
    memory
        .begin_turn(crate::BeginTurnIntent {
            key: key.clone(),
            turn_id: "dual-err-turn".into(),
            initial_items: vec![crate::TranscriptItemInput::UserMessage {
                text: "dual error check".into(),
                attachments: Vec::new(),
                steering: false,
                observed_at: 1_800_000_000,
                reply_to_item_id: None,
                actor: None,
                external_content: false,
            }],
            stale_open_turn_policy: crate::StaleOpenTurnPolicy::Reject,
            parent_turn_id: None,
            supersedes_turn_id: None,
            actor: None,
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
            mounted_relationship_id: None,
            host_refs: Vec::new(),
            now_secs: 1_800_000_000,
        })
        .unwrap();
    let v32_err = memory
        .finish_turn(
            crate::FinishTurnIntent {
                key,
                turn_id: "dual-err-turn".into(),
                terminal_status: TurnTerminalStatus::Completed,
                execution_observation: None,
                learning_input: Some(Box::new(legacy_req.learning.clone())),
                selection_receipt_id: None,
                now_secs: 1_800_000_000,
            },
            None,
        )
        .expect_err("v32 dual error must fail");
    assert!(
        format!("{v32_err:?}").contains("ReceiptInvalid"),
        "v32 path must check receipt before producer, got: {v32_err:?}"
    );
}
