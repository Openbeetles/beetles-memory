use std::sync::Arc;

use bm_adapter::{
    decode_json_adapter_command, dispatch_adapter_command, dispatch_adapter_command_with_services,
    governed_adapter_json_command_schema, AdapterAuthContext, AdapterCommand, AdapterEnvelope,
    AdapterErrorKey, AdapterMutationReliability, AdapterOperation, AdapterProtocolBinding,
    AdapterRequestIdentityError, AdapterRequestIdentityOwner, AdapterResponse,
    AdapterRuntimeServices, AdapterSdkReport, AdapterSource, TransportKind, TransportMode,
};
use bm_sdk::{
    AgentToolDescriptor, AgentToolRegistrySnapshot, AgentToolUsageFeedbackV3, CanonicalTurnDelta,
    ConversationKey, ConversationScope, HostRefVisibility, LlmClient, LlmHttpClient,
    LlmModelCompat, LlmResponse, LongTermMemoryKind, MemoryCandidateContent,
    MemoryCandidateSemanticDecision, MemoryCandidateSemanticJudgment, MemoryCandidateTarget,
    MemoryCapabilityPolicy, MemoryClock, MemoryCloseRequest, MemoryEvidenceAuthority,
    MemoryIdentity, MemoryLongTermControlView, MemoryLongTermListRequest, MemoryPrivacyClass,
    MemoryPrivacyPolicy, MemoryProjectionRequest, MemoryRecallRequest, MemoryRuntime, MemoryScope,
    MemorySemanticJudgmentSource, MemoryStoreHandle, MemorySubjectVisibilityPolicy,
    MemoryTranscriptAttrWriteRequest, MemoryTranscriptCommitRequest, MemoryTranscriptReplayRequest,
    MemoryTurnDeliveryStatus, MemoryTurnFinalizeRequest, MemoryTurnProtocol, MemoryTurnSource,
    MemoryWriteCandidate, MemoryWriteRequest, Message, NoopMemoryAuditSink,
    PostTurnLearningInputV3, PressureLevel, ProceduralApplicabilityContextV1, ProfileId,
    QueryFacetInput, ResponseBody, RuntimeLifecycleModeInput, RuntimeSkillListRequest,
    RuntimeSkillOwningScope, StopReason, StoreBackendConfig, ToolChoicePolicy, ToolExecutionFactV1,
    ToolExecutionOutcome, ToolObservationDigest, ToolSpec, TranscriptAttrEnvelope,
    TranscriptAttrGovernance, TranscriptAttrLink, TranscriptAttrRedactionPolicy,
    TranscriptAttrScope, TranscriptAttrSource, TranscriptAttrSourceKind, TranscriptAttrTarget,
    TranscriptAttrValueKind, TranscriptInputMessage, TranscriptReplayView,
};
use serde_json::json;

struct FixedClock;

#[test]
fn public_adapter_labels_are_stable_snake_case() {
    let operations = [
        (AdapterOperation::Write, "write"),
        (AdapterOperation::FinalizeTurn, "finalize_turn"),
        (AdapterOperation::Recall, "recall"),
        (AdapterOperation::Project, "project"),
        (AdapterOperation::Maintain, "maintain"),
        (AdapterOperation::Inspect, "inspect"),
        (AdapterOperation::Recover, "recover"),
        (AdapterOperation::Replay, "replay"),
        (AdapterOperation::LongTermList, "long_term_list"),
        (AdapterOperation::LongTermDetail, "long_term_detail"),
        (AdapterOperation::LongTermMutate, "long_term_mutate"),
        (AdapterOperation::LongTermPolicy, "long_term_policy"),
        (
            AdapterOperation::TranscriptAttrWrite,
            "transcript_attr_write",
        ),
        (AdapterOperation::Capabilities, "capabilities"),
        (AdapterOperation::Subscribe, "subscribe"),
        (AdapterOperation::Close, "close"),
    ];
    for (operation, label) in operations {
        assert_eq!(operation.as_str(), label);
        assert_eq!(operation.to_string(), label);
    }

    let errors = [
        (AdapterErrorKey::InvalidJson, "invalid_json"),
        (AdapterErrorKey::Unauthorized, "unauthorized"),
        (AdapterErrorKey::Forbidden, "forbidden"),
        (AdapterErrorKey::Duplicated, "duplicated"),
        (
            AdapterErrorKey::MutationOperationIdRequired,
            "mutation_operation_id_required",
        ),
        (
            AdapterErrorKey::MutationOperationConflict,
            "mutation_operation_conflict",
        ),
        (AdapterErrorKey::PayloadTooLarge, "payload_too_large"),
        (AdapterErrorKey::OperationMismatch, "operation_mismatch"),
        (
            AdapterErrorKey::RuntimeBindingMismatch,
            "runtime_binding_mismatch",
        ),
        (
            AdapterErrorKey::UnsupportedOperation,
            "unsupported_operation",
        ),
        (AdapterErrorKey::RuntimeRejected, "runtime_rejected"),
    ];
    for (error, label) in errors {
        assert_eq!(error.as_str(), label);
        assert_eq!(error.to_string(), label);
    }
}

#[test]
fn legacy_continuity_transfer_operations_are_not_deserializable() {
    for operation in ["export", "import"] {
        let encoded = format!("\"{operation}\"");
        let error = serde_json::from_str::<AdapterOperation>(&encoded)
            .expect_err("legacy continuity transfer operation must not remain public");
        assert!(error.to_string().contains("unknown variant"), "{error}");
    }
}

#[test]
fn idempotency_material_is_canonical_and_payload_sensitive() {
    let first = AdapterCommand::Close(MemoryCloseRequest {
        reason: "operator shutdown".to_string(),
    });
    let retry = AdapterCommand::Close(MemoryCloseRequest {
        reason: "operator shutdown".to_string(),
    });
    let different = AdapterCommand::Close(MemoryCloseRequest {
        reason: "policy shutdown".to_string(),
    });

    let first_material = first
        .idempotency_fingerprint_material()
        .expect("canonical first material");
    assert_eq!(
        first_material,
        retry
            .idempotency_fingerprint_material()
            .expect("canonical retry material")
    );
    assert_ne!(
        first_material,
        different
            .idempotency_fingerprint_material()
            .expect("canonical different material")
    );
}

#[test]
fn mutation_reliability_inventory_is_exhaustive_and_distinguishes_durable_receipts() {
    let operations = [
        (
            AdapterOperation::Write,
            AdapterMutationReliability::DurableStoreReceipt,
            true,
        ),
        (
            AdapterOperation::FinalizeTurn,
            AdapterMutationReliability::ExplicitlyNonDurable,
            true,
        ),
        (
            AdapterOperation::Recall,
            AdapterMutationReliability::NotMutation,
            false,
        ),
        (
            AdapterOperation::Project,
            AdapterMutationReliability::NotMutation,
            false,
        ),
        (
            AdapterOperation::Maintain,
            AdapterMutationReliability::ExplicitlyNonDurable,
            true,
        ),
        (
            AdapterOperation::Inspect,
            AdapterMutationReliability::NotMutation,
            false,
        ),
        (
            AdapterOperation::Recover,
            AdapterMutationReliability::ExplicitlyNonDurable,
            true,
        ),
        (
            AdapterOperation::Replay,
            AdapterMutationReliability::NotMutation,
            false,
        ),
        (
            AdapterOperation::LongTermList,
            AdapterMutationReliability::NotMutation,
            false,
        ),
        (
            AdapterOperation::LongTermDetail,
            AdapterMutationReliability::NotMutation,
            false,
        ),
        (
            AdapterOperation::LongTermMutate,
            AdapterMutationReliability::DurableStoreReceipt,
            true,
        ),
        (
            AdapterOperation::LongTermPolicyList,
            AdapterMutationReliability::NotMutation,
            false,
        ),
        (
            AdapterOperation::LongTermPolicyDetail,
            AdapterMutationReliability::NotMutation,
            false,
        ),
        (
            AdapterOperation::LongTermPolicy,
            AdapterMutationReliability::DurableStoreReceipt,
            true,
        ),
        (
            AdapterOperation::EvidenceDocumentList,
            AdapterMutationReliability::NotMutation,
            false,
        ),
        (
            AdapterOperation::EvidenceDocumentReplaceLogical,
            AdapterMutationReliability::ExplicitlyNonDurable,
            true,
        ),
        (
            AdapterOperation::TranscriptAttrWrite,
            AdapterMutationReliability::ExplicitlyNonDurable,
            true,
        ),
        (
            AdapterOperation::ListConversations,
            AdapterMutationReliability::NotMutation,
            false,
        ),
        (
            AdapterOperation::QueryTranscriptTimeline,
            AdapterMutationReliability::NotMutation,
            false,
        ),
        (
            AdapterOperation::SearchTranscripts,
            AdapterMutationReliability::NotMutation,
            false,
        ),
        (
            AdapterOperation::CompactConversation,
            AdapterMutationReliability::DurableStoreReceipt,
            true,
        ),
        (
            AdapterOperation::CreateConversation,
            AdapterMutationReliability::DurableStoreReceipt,
            true,
        ),
        (
            AdapterOperation::UpdateConversationMeta,
            AdapterMutationReliability::DurableStoreReceipt,
            true,
        ),
        (
            AdapterOperation::BeginTurn,
            AdapterMutationReliability::DurableStoreReceipt,
            true,
        ),
        (
            AdapterOperation::AppendTurnItems,
            AdapterMutationReliability::DurableStoreReceipt,
            true,
        ),
        (
            AdapterOperation::FinishTurn,
            AdapterMutationReliability::DurableStoreReceipt,
            true,
        ),
        (
            AdapterOperation::RecordWorkMilestone,
            AdapterMutationReliability::DurableStoreReceipt,
            true,
        ),
        (
            AdapterOperation::ReadTurnItemsPage,
            AdapterMutationReliability::NotMutation,
            false,
        ),
        (
            AdapterOperation::ReadTranscriptBlob,
            AdapterMutationReliability::NotMutation,
            false,
        ),
        (
            AdapterOperation::ExportTranscript,
            AdapterMutationReliability::NotMutation,
            false,
        ),
        (
            AdapterOperation::Capabilities,
            AdapterMutationReliability::NotMutation,
            false,
        ),
        (
            AdapterOperation::Subscribe,
            AdapterMutationReliability::NotMutation,
            false,
        ),
        (
            AdapterOperation::Close,
            AdapterMutationReliability::ExplicitlyNonDurable,
            true,
        ),
    ];
    assert_eq!(operations.len(), AdapterOperation::ALL.len());
    for (operation, reliability, reserved_in_flight) in operations {
        assert_eq!(operation.mutation_reliability(), reliability, "{operation}");
        assert_eq!(
            operation.requires_in_flight_reservation(),
            reserved_in_flight,
            "{operation}"
        );
    }
    let runtime = runtime();
    let lease = runtime
        .acquire_runtime_budget_lease()
        .expect("runtime budget lease");
    let binding = AdapterProtocolBinding::for_runtime(&runtime, &lease);
    assert_eq!(
        binding.capabilities.mutation_operation_inventory.len(),
        AdapterOperation::ALL.len()
    );
    assert_eq!(
        binding.capabilities.mutation_receipt_policy.retention,
        bm_sdk::MutationOperationReceiptRetentionPolicy::PinnedUntilCapacity
    );
    assert!(
        !binding
            .capabilities
            .mutation_receipt_policy
            .automatic_eviction
    );
    assert_eq!(
        binding
            .capabilities
            .mutation_receipt_policy
            .capacity_exhaustion,
        bm_sdk::MutationOperationReceiptCapacityExhaustion::FailClosed
    );
    assert_eq!(
        binding
            .capabilities
            .mutation_receipt_policy
            .durable_json_entries_per_operation,
        2
    );
    assert_eq!(
        binding
            .capabilities
            .mutation_receipt_policy
            .durable_events_per_operation,
        2
    );
}

#[test]
fn legacy_flat_procedural_adapter_write_shape_is_not_deserializable() {
    let error = decode_json_adapter_command(
        AdapterOperation::Write,
        r#"{"name":"runtime_skill__clock","content":"Clock"}"#,
    )
    .expect_err("legacy flat procedural write must not remain public");
    assert_eq!(error.stage(), "adapter_json_command");
}

#[test]
fn long_term_mutation_and_policy_fingerprints_are_stable_and_field_sensitive() {
    for (operation, body, different_body) in [
        (
            AdapterOperation::LongTermMutate,
            r#"{"operation":{"delete":{"target":{"record_id":"record-a"}}},"reason":"operator delete","dry_run":true}"#,
            r#"{"operation":{"delete":{"target":{"record_id":"record-b"}}},"reason":"operator delete","dry_run":true}"#,
        ),
        (
            AdapterOperation::LongTermPolicy,
            r#"{"operation":{"resume":{"target":{"policy_id":"policy-release","policy_revision":1}}},"reason":"resume release memory","dry_run":true}"#,
            r#"{"operation":{"resume":{"target":{"policy_id":"policy-release","policy_revision":2}}},"reason":"resume release memory","dry_run":true}"#,
        ),
    ] {
        let first = decode_json_adapter_command(operation, body).expect("first command");
        let retry = decode_json_adapter_command(operation, body).expect("retry command");
        let different =
            decode_json_adapter_command(operation, different_body).expect("different command");
        assert_eq!(
            first
                .idempotency_fingerprint_material()
                .expect("first material"),
            retry
                .idempotency_fingerprint_material()
                .expect("retry material")
        );
        assert_ne!(
            first
                .idempotency_fingerprint_material()
                .expect("first material"),
            different
                .idempotency_fingerprint_material()
                .expect("different material")
        );
    }
}

#[test]
fn transport_request_identity_is_unique_but_missing_caller_key_has_no_durable_operation_id() {
    let owner = AdapterRequestIdentityOwner::new(TransportKind::Wss, "session-1", "principal-a");

    let first = owner.issue(None).expect("first identity");
    let second = owner.issue(None).expect("second identity");

    assert_ne!(first.request_id, second.request_id);
    assert_ne!(first.audit_id, second.audit_id);
    assert_eq!(first.mutation_operation_id, None);
    assert_eq!(second.mutation_operation_id, None);
}

#[test]
fn explicit_mutation_operation_identity_is_transport_neutral_and_principal_scoped() {
    let first_owner =
        AdapterRequestIdentityOwner::new(TransportKind::Mcp, "server-a", "principal-a");
    let retry_owner =
        AdapterRequestIdentityOwner::new(TransportKind::Wss, "session-b", "principal-a");
    let other_principal =
        AdapterRequestIdentityOwner::new(TransportKind::Mcp, "server-a", "principal-b");

    let first = first_owner
        .issue(Some("caller-key"))
        .expect("first identity");
    let retry = retry_owner
        .issue(Some("caller-key"))
        .expect("retry identity");
    let isolated = other_principal
        .issue(Some("caller-key"))
        .expect("isolated identity");

    assert_eq!(first.mutation_operation_id, retry.mutation_operation_id);
    assert_ne!(first.request_id, retry.request_id);
    assert_ne!(first.mutation_operation_id, isolated.mutation_operation_id);
    let operation_id = first
        .mutation_operation_id
        .as_deref()
        .expect("explicit mutation operation id");
    assert!(!operation_id.contains("principal-a"));
    assert!(!operation_id.contains("caller-key"));
    assert!(operation_id.starts_with("explicit:v1:sha256:"));
}

#[test]
fn transport_identity_rejects_missing_authority_material() {
    let missing_principal = AdapterRequestIdentityOwner::new(TransportKind::A2a, "peer", " ");
    assert_eq!(
        missing_principal.issue(None),
        Err(AdapterRequestIdentityError::EmptyPrincipal)
    );

    let owner = AdapterRequestIdentityOwner::new(TransportKind::A2a, "peer", "principal");
    assert_eq!(
        owner.issue(Some(" ")),
        Err(AdapterRequestIdentityError::EmptyExplicitIdempotencyKey)
    );
}

impl MemoryClock for FixedClock {
    fn now_secs(&self) -> u64 {
        1_800_000_000
    }
}

fn host_test_profile() -> ProfileId {
    #[cfg(target_os = "macos")]
    {
        ProfileId::DesktopMacosStandaloneMemory
    }
    #[cfg(target_os = "windows")]
    {
        ProfileId::DesktopWindowsEmbeddedSdk
    }
    #[cfg(target_os = "linux")]
    {
        ProfileId::DesktopLinuxEmbeddedSdk
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        ProfileId::EspEmbeddedSdk
    }
}

fn runtime() -> MemoryRuntime {
    let store = MemoryStoreHandle::open_in_memory(
        StoreBackendConfig::in_memory(host_test_profile()).expect("config"),
    )
    .expect("store");
    MemoryRuntime::builder()
        .identity(MemoryIdentity::new("agent-main", "owner-default").expect("identity"))
        .scope(MemoryScope::new("local", "chat-1").expect("scope"))
        .store(store)
        .clock(Arc::new(FixedClock))
        .capability_policy(MemoryCapabilityPolicy::strict_profile())
        .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
        .audit_sink(Arc::new(NoopMemoryAuditSink))
        .build()
        .expect("runtime")
}

fn envelope<T>(
    runtime: &MemoryRuntime,
    operation: AdapterOperation,
    payload: T,
) -> AdapterEnvelope<T> {
    let lease = runtime
        .acquire_runtime_budget_lease()
        .expect("runtime budget lease");
    AdapterEnvelope {
        protocol_version: bm_adapter::ExternalAiMemoryProtocolVersion::V2,
        runtime_binding: bm_adapter::AdapterProtocolBinding::for_runtime(runtime, &lease),
        request_id: "req-1".to_string(),
        transport: TransportKind::Http,
        mode: TransportMode::Server,
        operation,
        source: AdapterSource {
            source_id: "source-1".to_string(),
            source_kind: "http_client".to_string(),
            agent_id: "agent-main".to_string(),
            owner_id: "owner-default".to_string(),
            channel: "local".to_string(),
            chat_id: "chat-1".to_string(),
        },
        auth: AdapterAuthContext {
            authenticated: true,
            auth_kind: "token".to_string(),
            principal: "operator".to_string(),
        },
        mutation_operation_id: Some("idem-1".to_string()),
        audit_id: "audit-1".to_string(),
        payload,
    }
}

fn durable_write_command(summary: &str) -> AdapterCommand {
    let target = MemoryCandidateTarget::LongTermMemory {
        kind: LongTermMemoryKind::Project,
        topic: "adapter-v2".to_string(),
    };
    AdapterCommand::Write(MemoryWriteRequest::Candidates {
        candidates: vec![MemoryWriteCandidate {
            candidate_id: "adapter-v2-candidate".to_string(),
            authority: MemoryEvidenceAuthority::ProgramMemoryCanonical,
            target: target.clone(),
            long_term_subject_visibility: Some(MemorySubjectVisibilityPolicy::AllSubjects),
            privacy: MemoryPrivacyClass::SharedWithSubject,
            content: MemoryCandidateContent::Text {
                topic: "adapter-v2".to_string(),
                body: summary.to_string(),
                keywords: vec!["adapter".to_string(), "receipt".to_string()],
            },
            evidence_refs: vec!["adapter-v2:contract".to_string()],
            canonical_entities: Vec::new(),
            semantic_judgment: Some(MemoryCandidateSemanticJudgment {
                source: MemorySemanticJudgmentSource::RuntimeGate,
                decision: MemoryCandidateSemanticDecision::Accept,
                governed_target: Some(target),
                reason: "adapter V2 durable receipt fixture".to_string(),
            }),
            governed_evidence_refs: Vec::new(),
        }],
    })
}

#[test]
fn adapter_decodes_the_typed_factual_memory_write_contract() {
    let AdapterCommand::Write(request) = durable_write_command("typed factual adapter write")
    else {
        panic!("fixture must be a typed write command");
    };
    let body = serde_json::to_string(&request).expect("serialize typed write request");

    let decoded = decode_json_adapter_command(AdapterOperation::Write, &body)
        .expect("typed factual write must cross the thin adapter");
    let AdapterCommand::Write(MemoryWriteRequest::Candidates { candidates }) = decoded else {
        panic!("adapter must preserve the SDK write request variant");
    };
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].candidate_id, "adapter-v2-candidate");
}

#[test]
fn adapter_rejects_procedural_candidate_without_creating_a_runtime_skill() {
    let runtime = runtime();
    let mounted_subject_id = runtime.scoped_runtime().mounted_subject_id.clone();
    let target = MemoryCandidateTarget::ProceduralMemory {
        name: "runtime_skill__adapter_forbidden".to_string(),
        topic: "forbidden adapter procedure".to_string(),
    };
    let request = MemoryWriteRequest::Candidates {
        candidates: vec![MemoryWriteCandidate {
            candidate_id: "adapter-forbidden-procedural-candidate".to_string(),
            authority: MemoryEvidenceAuthority::ProgramMemoryCanonical,
            target: target.clone(),
            long_term_subject_visibility: None,
            privacy: MemoryPrivacyClass::SharedWithSubject,
            content: MemoryCandidateContent::RuntimeSkill {
                name: "runtime_skill__adapter_forbidden".to_string(),
                topic: "forbidden adapter procedure".to_string(),
                title: "Forbidden adapter procedure".to_string(),
                summary: "Caller-authored procedures do not establish learning authority."
                    .to_string(),
                content: "1. Attempt an adapter write.\n2. Verify exact rejection.".to_string(),
                citations: vec!["synthetic:adapter-negative".to_string()],
            },
            evidence_refs: vec!["synthetic:adapter-negative".to_string()],
            canonical_entities: Vec::new(),
            semantic_judgment: Some(MemoryCandidateSemanticJudgment {
                source: MemorySemanticJudgmentSource::RuntimeGate,
                decision: MemoryCandidateSemanticDecision::Accept,
                governed_target: Some(target),
                reason: "negative transport authority contract".to_string(),
            }),
            governed_evidence_refs: Vec::new(),
        }],
    };
    let body = serde_json::to_string(&request).expect("serialize procedural request");
    let command = decode_json_adapter_command(AdapterOperation::Write, &body)
        .expect("adapter must decode before the SDK authority owner decides");
    #[cfg(feature = "nonproduction-replay-harness")]
    let before = runtime.replay_harness().export_store_snapshot().unwrap();
    let rejection = dispatch_adapter_command(
        &runtime,
        envelope(&runtime, AdapterOperation::Write, command),
    )
    .expect_err("SDK authority rejects before an adapter report can be formed");
    #[cfg(feature = "nonproduction-replay-harness")]
    assert!(
        runtime.replay_harness().export_store_snapshot().unwrap() == before,
        "rejected procedural intent must leave all Store documents and events unchanged"
    );
    let bm_sdk::Error::Other { source, .. } = rejection else {
        panic!("typed SDK rejection")
    };
    let rejection = source
        .downcast_ref::<bm_sdk::ProceduralLearningSdkError>()
        .unwrap();
    assert_eq!(
        rejection.key,
        bm_sdk::ProceduralLearningErrorKeyV1::TransitionRequiresGovernance
    );
    let report = runtime
        .list_runtime_skills(RuntimeSkillListRequest {
            owning_scope: RuntimeSkillOwningScope::Subject { mounted_subject_id },
            query: None,
            include_disabled: true,
            include_retired: true,
            limit: 16,
        })
        .expect("runtime skill list");
    assert_eq!(report.total, Some(0));
    assert!(report.skills.is_empty());
}

#[test]
fn v1_durable_mutation_and_v2_missing_operation_identity_fail_closed() {
    let runtime = runtime();
    let mut legacy = envelope(
        &runtime,
        AdapterOperation::Write,
        durable_write_command("legacy mutation"),
    );
    legacy.protocol_version = bm_adapter::ExternalAiMemoryProtocolVersion::V1;
    let legacy_response = dispatch_adapter_command(&runtime, legacy).expect("legacy response");
    assert!(matches!(
        legacy_response,
        AdapterResponse::Rejected {
            error_key: AdapterErrorKey::RuntimeBindingMismatch,
            ..
        }
    ));

    for mutation_operation_id in [None, Some(String::new()), Some(" spaced ".to_string())] {
        let mut missing = envelope(
            &runtime,
            AdapterOperation::Write,
            durable_write_command("missing identity"),
        );
        missing.mutation_operation_id = mutation_operation_id;
        let response = dispatch_adapter_command(&runtime, missing).expect("missing id response");
        assert!(matches!(
            response,
            AdapterResponse::Rejected {
                error_key: AdapterErrorKey::MutationOperationIdRequired,
                ..
            }
        ));
    }
}

#[test]
fn v1_rejects_every_mutation_reliability_class_but_keeps_reads() {
    let runtime = runtime();
    let mut non_durable = envelope(
        &runtime,
        AdapterOperation::FinalizeTurn,
        AdapterCommand::FinalizeTurn(Box::new(MemoryTurnFinalizeRequest {
            turn: CanonicalTurnDelta {
                turn_id: "turn-v1-rejected".to_string(),
                conversation: ConversationScope {
                    channel: "local".to_string(),
                    chat_id: "chat-1".to_string(),
                    conversation_id: None,
                },
                subject: bm_sdk::default_agent_subject_id("agent-main"),
                delivery_status: MemoryTurnDeliveryStatus::Delivered,
                source: MemoryTurnSource {
                    ingress: bm_sdk::IngressKind::User,
                    channel: "local".to_string(),
                    provider: None,
                    protocol: MemoryTurnProtocol::Native,
                    endpoint: None,
                    model_alias: None,
                    model_resolved: None,
                    request_id: None,
                    client_conversation_hint: None,
                },
                actor: None,
                input_messages: vec![TranscriptInputMessage::user("v1 mutation")],
                assistant_messages: vec![bm_sdk::TranscriptAssistantMessage::complete(
                    TranscriptInputMessage::assistant("rejected"),
                )],
                tool_observations: Vec::new(),
                external_content_used: false,
                candidate_ids: Vec::new(),
            },
            learning: bm_sdk::PostTurnLearningInputV3::empty(),
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
        })),
    );
    non_durable.protocol_version = bm_adapter::ExternalAiMemoryProtocolVersion::V1;
    assert!(matches!(
        dispatch_adapter_command(&runtime, non_durable).expect("V1 mutation rejection"),
        AdapterResponse::Rejected {
            error_key: AdapterErrorKey::RuntimeBindingMismatch,
            ..
        }
    ));

    let mut read = envelope(
        &runtime,
        AdapterOperation::Recall,
        AdapterCommand::Recall(MemoryRecallRequest {
            temporal_operation: bm_sdk::MemoryRecallTemporalOperation::Current,
            structured_query_facets: Vec::new(),
            query: "v1 read".to_string(),
            limit: 1,
            tool_registry_refs: Vec::new(),
        }),
    );
    read.protocol_version = bm_adapter::ExternalAiMemoryProtocolVersion::V1;
    assert!(matches!(
        dispatch_adapter_command(&runtime, read).expect("V1 read"),
        AdapterResponse::Accepted { .. }
    ));
}

#[test]
fn v2_commit_and_replay_return_the_same_typed_safe_receipt_and_conflict_is_structured() {
    let runtime = runtime();
    let first = dispatch_adapter_command(
        &runtime,
        envelope(
            &runtime,
            AdapterOperation::Write,
            durable_write_command("stable intent"),
        ),
    )
    .expect("first mutation");
    let AdapterResponse::Accepted {
        receipt: Some(committed_receipt),
        ..
    } = first
    else {
        panic!("first durable mutation must return its committed receipt");
    };

    let replay = dispatch_adapter_command(
        &runtime,
        envelope(
            &runtime,
            AdapterOperation::Write,
            durable_write_command("stable intent"),
        ),
    )
    .expect("replayed mutation");
    let AdapterResponse::Replayed {
        mutation_operation_id,
        receipt,
        ..
    } = replay
    else {
        panic!("expected durable replay, got {replay:?}");
    };
    assert_eq!(mutation_operation_id, "idem-1");
    assert_eq!(receipt.mutation_operation_id, "idem-1");
    assert_eq!(receipt, committed_receipt);
    let encoded = serde_json::to_string(&receipt).expect("safe receipt JSON");
    for forbidden in [
        "memory_space_id",
        "mounted_subject_id",
        "intent_digest",
        "effect_plan_digest",
        "Durable operation receipt contract",
    ] {
        assert!(!encoded.contains(forbidden), "receipt leaked {forbidden}");
    }

    let conflict = dispatch_adapter_command(
        &runtime,
        envelope(
            &runtime,
            AdapterOperation::Write,
            durable_write_command("different intent"),
        ),
    )
    .expect("conflicting mutation response");
    assert!(matches!(
        conflict,
        AdapterResponse::Rejected {
            error_key: AdapterErrorKey::MutationOperationConflict,
            ..
        }
    ));
}

#[test]
fn recall_command_dispatches_through_memory_runtime() {
    let runtime = runtime();
    let response = dispatch_adapter_command(
        &runtime,
        envelope(
            &runtime,
            AdapterOperation::Recall,
            AdapterCommand::Recall(MemoryRecallRequest {
                temporal_operation: bm_sdk::MemoryRecallTemporalOperation::Current,
                structured_query_facets: Vec::new(),
                query: "release".to_string(),
                limit: 2,
                tool_registry_refs: Vec::new(),
            }),
        ),
    )
    .expect("dispatch");

    match response {
        AdapterResponse::Accepted {
            request_id,
            audit_id,
            report: AdapterSdkReport::Recall(report),
            ..
        } => {
            assert_eq!(request_id, "req-1");
            assert_eq!(audit_id, "audit-1");
            assert_eq!(report.query, "release");
        }
        other => panic!("unexpected response: {other:?}"),
    }
}

#[test]
fn project_command_returns_only_the_adapter_projection_contract() {
    let runtime = runtime();
    let response = dispatch_adapter_command(
        &runtime,
        envelope(
            &runtime,
            AdapterOperation::Project,
            AdapterCommand::Project(MemoryProjectionRequest {
                binding: bm_sdk::ProceduralProjectionBindingV1::Preview,
                temporal_operation: bm_sdk::MemoryRecallTemporalOperation::Current,
                structured_query_facets: Vec::new(),
                user_query: "release".to_string(),
                system_max_len: 1024,
                recent_messages_limit: 2,
                pressure: PressureLevel::Normal,
                mode_input: RuntimeLifecycleModeInput::default(),
                tool_registry_refs: Vec::new(),
            }),
        ),
    )
    .expect("dispatch project");

    match response {
        AdapterResponse::Accepted {
            report: AdapterSdkReport::Project(report),
            ..
        } => {
            assert_eq!(report.chars, report.projection_block.chars().count());
            assert!(!report.audit.projection_id.is_empty());
            assert!(report.audit.disclosure_integrity_passed);
            assert_eq!(report.audit.raw_private_violation_count, 0);
        }
        other => panic!("unexpected response: {other:?}"),
    }
}

#[test]
fn adapter_projection_path_has_no_provider_payload_capability() {
    let contract = include_str!("../src/contract.rs");
    let dispatch = include_str!("../src/dispatch.rs");

    for forbidden in [
        "MemoryProjectionOutput",
        "ProviderProjectionPayload",
        "provider_payload",
        "system_memory_block",
    ] {
        assert!(
            !contract.contains(forbidden),
            "adapter contract gained provider capability: {forbidden}"
        );
        assert!(
            !dispatch.contains(forbidden),
            "adapter dispatch gained provider capability: {forbidden}"
        );
    }
    assert!(dispatch.contains(".project_safe(request)"));
}

#[test]
fn operation_mismatch_is_rejected_before_runtime_call() {
    let runtime = runtime();
    let response = dispatch_adapter_command(
        &runtime,
        envelope(
            &runtime,
            AdapterOperation::Write,
            AdapterCommand::Recall(MemoryRecallRequest {
                temporal_operation: bm_sdk::MemoryRecallTemporalOperation::Current,
                structured_query_facets: Vec::new(),
                query: "release".to_string(),
                limit: 2,
                tool_registry_refs: Vec::new(),
            }),
        ),
    )
    .expect("dispatch");

    match response {
        AdapterResponse::Rejected { error_key, .. } => {
            assert_eq!(error_key, AdapterErrorKey::OperationMismatch);
        }
        other => panic!("unexpected response: {other:?}"),
    }
}

#[test]
fn json_adapter_preserves_structured_query_facets_for_recall_and_projection() {
    let recall = decode_json_adapter_command(
        AdapterOperation::Recall,
        r#"{
            "temporal_operation":{"kind":"current"},
            "query":"typed entity",
            "structured_query_facets":[
                {"kind":"unresolved_entity","value":"Alice"}
            ]
        }"#,
    )
    .expect("decode typed recall");
    let AdapterCommand::Recall(recall) = recall else {
        panic!("expected recall command");
    };
    assert_eq!(
        recall.structured_query_facets,
        vec![QueryFacetInput::UnresolvedEntity("Alice".to_string())]
    );

    let project = decode_json_adapter_command(
        AdapterOperation::Project,
        r#"{
            "binding":{"kind":"preview"},
            "temporal_operation":{"kind":"current"},
            "user_query":"typed temporal",
            "system_max_len":4096,
            "structured_query_facets":[
                {"kind":"unresolved_temporal","value":"last week"}
            ]
        }"#,
    )
    .expect("decode typed projection");
    let AdapterCommand::Project(project) = project else {
        panic!("expected project command");
    };
    assert_eq!(
        project.structured_query_facets,
        vec![QueryFacetInput::UnresolvedTemporal("last week".to_string())]
    );
}

#[test]
fn recall_and_project_json_require_strict_typed_temporal_operation() {
    let recall = decode_json_adapter_command(
        AdapterOperation::Recall,
        r#"{
            "temporal_operation":{"kind":"historical_as_of","as_of_time":1700000000},
            "query":"typed historical recall"
        }"#,
    )
    .expect("typed historical recall");
    let AdapterCommand::Recall(recall) = recall else {
        panic!("expected recall command");
    };
    assert_eq!(
        recall.temporal_operation,
        bm_sdk::MemoryRecallTemporalOperation::HistoricalAsOf {
            as_of_time: 1_700_000_000
        }
    );

    for body in [
        r#"{"query":"missing temporal"}"#,
        r#"{"temporal_operation":{"kind":"unknown"},"query":"unknown variant"}"#,
        r#"{"temporal_operation":{"kind":"current"},"query":"unknown field","legacy":true}"#,
    ] {
        assert!(
            decode_json_adapter_command(AdapterOperation::Recall, body).is_err(),
            "strict recall payload unexpectedly accepted: {body}"
        );
    }

    let project = decode_json_adapter_command(
        AdapterOperation::Project,
        r#"{
            "binding":{"kind":"preview"},
            "temporal_operation":{"kind":"historical_as_of","as_of_time":1700000001},
            "user_query":"typed historical project",
            "system_max_len":4096
        }"#,
    )
    .expect("typed historical project");
    let AdapterCommand::Project(project) = project else {
        panic!("expected project command");
    };
    assert_eq!(
        project.temporal_operation,
        bm_sdk::MemoryRecallTemporalOperation::HistoricalAsOf {
            as_of_time: 1_700_000_001
        }
    );
    assert!(decode_json_adapter_command(
        AdapterOperation::Project,
        r#"{
            "binding":{"kind":"preview"},
            "temporal_operation":{"kind":"current"},
            "query":"legacy alias",
            "system_max_len":4096
        }"#,
    )
    .is_err());
    assert!(decode_json_adapter_command(
        AdapterOperation::Project,
        r#"{
            "temporal_operation":{"kind":"current"},
            "user_query":"missing projection binding",
            "system_max_len":4096
        }"#,
    )
    .is_err());
}

#[test]
fn adapter_safe_dto_is_strict_and_all_protocol_sources_delegate_to_its_owner() {
    let runtime = runtime();
    let response = dispatch_adapter_command(
        &runtime,
        envelope(
            &runtime,
            AdapterOperation::Recall,
            AdapterCommand::Recall(MemoryRecallRequest {
                temporal_operation: bm_sdk::MemoryRecallTemporalOperation::Current,
                structured_query_facets: Vec::new(),
                query: "governed safe dto".to_string(),
                limit: 2,
                tool_registry_refs: Vec::new(),
            }),
        ),
    )
    .expect("dispatch governed recall");
    let AdapterResponse::Accepted {
        report: AdapterSdkReport::Recall(report),
        ..
    } = response
    else {
        panic!("accepted governed recall report");
    };
    let dto = AdapterSdkReport::Recall(report)
        .governed_safe_report()
        .expect("governed safe DTO");
    let encoded = serde_json::to_string(&dto).expect("serialize governed safe DTO");
    for forbidden in [
        "owner_id",
        "owner_revision_ref",
        "procedure_content",
        "private_garden",
        "state_digest",
    ] {
        assert!(
            !encoded.contains(forbidden),
            "adapter safe DTO leaked {forbidden}: {encoded}"
        );
    }
    let decoded: bm_adapter::AdapterGovernedSafeReportV1 =
        serde_json::from_str(&encoded).expect("strict governed safe DTO round-trip");
    assert_eq!(decoded, dto);
    let mut unknown: serde_json::Value =
        serde_json::from_str(&encoded).expect("safe DTO JSON value");
    unknown["unknown_business_field"] = serde_json::json!(true);
    assert!(serde_json::from_value::<bm_adapter::AdapterGovernedSafeReportV1>(unknown).is_err());

    for source in [
        include_str!("../../http/src/lib.rs"),
        include_str!("../../wss/src/lib.rs"),
        include_str!("../../mcp/src/lib.rs"),
        include_str!("../../a2a/src/lib.rs"),
        include_str!("../../cli/src/lib.rs"),
    ] {
        assert!(
            source.contains(".governed_safe_report()") || source.contains(".render_accepted_json(")
        );
        assert!(!source.contains("procedural_delivery_reports"));
    }
}

#[test]
fn governed_request_schema_is_owned_once_by_the_adapter_contract() {
    let write =
        governed_adapter_json_command_schema(AdapterOperation::Write).expect("write schema");
    assert_eq!(
        write.field_names,
        ["kind", "candidates", "extraction", "mutations"]
    );
    assert!(write.input_schema["oneOf"].is_array());
    assert_eq!(
        write.input_schema["oneOf"][0]["required"],
        json!(["kind", "candidates"])
    );
    assert_eq!(
        write.input_schema["oneOf"][1]["required"],
        json!(["kind", "extraction"])
    );
    assert_eq!(
        write.input_schema["oneOf"][2]["required"],
        json!(["kind", "mutations"])
    );

    let recall =
        governed_adapter_json_command_schema(AdapterOperation::Recall).expect("recall schema");
    assert_eq!(
        recall.field_names,
        [
            "temporal_operation",
            "query",
            "limit",
            "structured_query_facets",
            "tool_registry_refs",
        ]
    );
    assert_eq!(
        recall.input_schema["required"],
        json!(["temporal_operation", "query"])
    );
    assert_eq!(recall.input_schema["additionalProperties"], false);
    assert!(recall.input_schema["properties"].get("binding").is_none());
    assert!(recall.input_schema["properties"]["temporal_operation"]["oneOf"].is_array());
    assert_eq!(
        recall.input_schema["properties"]["temporal_operation"]["oneOf"][1]["properties"]
            ["as_of_time"]["minimum"],
        1
    );

    let project =
        governed_adapter_json_command_schema(AdapterOperation::Project).expect("project schema");
    assert_eq!(
        project.field_names,
        [
            "binding",
            "temporal_operation",
            "user_query",
            "system_max_len",
            "recent_messages_limit",
            "pressure",
            "mode_input",
            "structured_query_facets",
            "tool_registry_refs",
            "external_grounded_snippets",
        ]
    );
    assert_eq!(
        project.input_schema["required"],
        json!([
            "binding",
            "temporal_operation",
            "user_query",
            "system_max_len"
        ])
    );
    assert_eq!(project.input_schema["additionalProperties"], false);
    assert!(project.input_schema["properties"]["binding"]["oneOf"].is_array());
    assert_eq!(
        project.input_schema["properties"]["binding"]["oneOf"][1]["required"],
        json!(["kind", "turn_id"])
    );

    let finalize = governed_adapter_json_command_schema(AdapterOperation::FinalizeTurn)
        .expect("finalize turn schema");
    assert_eq!(
        finalize.input_schema["required"],
        json!(["turn", "learning"])
    );
    assert_eq!(finalize.input_schema["additionalProperties"], false);
    assert_eq!(
        finalize.input_schema["properties"]["turn"]["type"],
        "object"
    );
    assert_eq!(
        finalize.input_schema["properties"]["learning"]["type"],
        "object"
    );
    assert!(governed_adapter_json_command_schema(AdapterOperation::Subscribe).is_none());

    let capabilities = governed_adapter_json_command_schema(AdapterOperation::Capabilities)
        .expect("capabilities schema");
    assert!(capabilities.field_names.is_empty());
    assert_eq!(capabilities.input_schema["additionalProperties"], false);
    assert!(decode_json_adapter_command(AdapterOperation::Capabilities, "").is_ok());
    assert!(decode_json_adapter_command(AdapterOperation::Capabilities, "   ").is_ok());
    assert!(decode_json_adapter_command(AdapterOperation::Capabilities, "{}").is_ok());
    assert_eq!(
        decode_json_adapter_command(AdapterOperation::Capabilities, r#"{"unknown":1}"#)
            .expect_err("capabilities must reject unknown fields")
            .stage(),
        "adapter_json_command"
    );

    let inspect =
        governed_adapter_json_command_schema(AdapterOperation::Inspect).expect("inspect schema");
    assert_eq!(
        inspect.input_schema["required"],
        json!(["query", "system_max_len"])
    );
    assert_eq!(inspect.input_schema["additionalProperties"], false);

    let replay =
        governed_adapter_json_command_schema(AdapterOperation::Replay).expect("replay schema");
    assert_eq!(replay.input_schema["required"], json!(["chat_id"]));
    assert_eq!(replay.input_schema["additionalProperties"], false);

    let lt_list = governed_adapter_json_command_schema(AdapterOperation::LongTermList)
        .expect("long_term_list schema");
    assert_eq!(lt_list.input_schema["required"], json!([]));
    assert_eq!(
        lt_list.input_schema["properties"]["query"]["type"],
        "object"
    );
    assert_eq!(
        lt_list.input_schema["properties"]["cursor"]["type"],
        json!(["string", "null"])
    );
    assert_eq!(
        lt_list.input_schema["properties"]["view"]["enum"],
        json!(["host_ui", "operator", "raw_owner"])
    );

    let lt_detail = governed_adapter_json_command_schema(AdapterOperation::LongTermDetail)
        .expect("long_term_detail schema");
    assert_eq!(lt_detail.input_schema["required"], json!(["target"]));
    assert_eq!(
        lt_detail.input_schema["properties"]["target"]["type"],
        "object"
    );
    assert_eq!(
        lt_detail.input_schema["properties"]["view"]["enum"],
        json!(["host_ui", "operator", "raw_owner"])
    );

    let lt_mutate = governed_adapter_json_command_schema(AdapterOperation::LongTermMutate)
        .expect("long_term_mutate schema");
    assert_eq!(
        lt_mutate.input_schema["required"],
        json!(["operation", "reason"])
    );
    assert_eq!(
        lt_mutate.input_schema["properties"]["operation"]["type"],
        "object"
    );
    assert_eq!(
        lt_mutate.input_schema["properties"]["dry_run"]["type"],
        "boolean"
    );

    let attr_write = governed_adapter_json_command_schema(AdapterOperation::TranscriptAttrWrite)
        .expect("transcript_attr_write schema");
    assert_eq!(
        attr_write.input_schema["required"],
        json!(["memory_space_id", "channel_id", "conversation_id"])
    );
    assert_eq!(
        attr_write.input_schema["properties"]["attrs"]["type"],
        "array"
    );
    assert_eq!(
        attr_write.input_schema["properties"]["dry_run"]["type"],
        "boolean"
    );

    for (operation, payload) in [
        (
            AdapterOperation::Inspect,
            r#"{"query":"release","system_max_len":512,"unknown":true}"#,
        ),
        (
            AdapterOperation::Replay,
            r#"{"chat_id":"chat-1","unknown":true}"#,
        ),
        (
            AdapterOperation::LongTermList,
            r#"{"view":"host_ui","unknown":true}"#,
        ),
        (
            AdapterOperation::LongTermDetail,
            r#"{"target":{"record_id":"r1"},"unknown":true}"#,
        ),
        (
            AdapterOperation::LongTermMutate,
            r#"{"operation":{"delete":{"target":{"record_id":"r1"}}},"reason":"audit","unknown":true}"#,
        ),
        (
            AdapterOperation::LongTermPolicy,
            r#"{"operation":{"resume":{"target":{"policy_id":"p1","policy_revision":1}}},"reason":"audit","unknown":true}"#,
        ),
        (
            AdapterOperation::TranscriptAttrWrite,
            r#"{"memory_space_id":"ms1","channel_id":"ch1","conversation_id":"cv1","unknown":true}"#,
        ),
        (AdapterOperation::Maintain, r#"{"unknown":true}"#),
        (AdapterOperation::Recover, r#"{"unknown":true}"#),
        (AdapterOperation::Close, r#"{"unknown":true}"#),
    ] {
        let err = decode_json_adapter_command(operation, payload)
            .expect_err("unknown field must be rejected");
        assert_eq!(
            err.stage(),
            "adapter_json_command",
            "operation {:?} failed deny_unknown_fields stage",
            operation
        );
        assert!(
            err.to_string().contains("unknown field"),
            "operation {:?} should fail specifically on unknown field, got: {err}",
            operation
        );
    }
}

#[test]
fn macos_standalone_profile_forwarding_is_exact_for_wss_and_mcp() {
    for manifest in [
        include_str!("../../wss/Cargo.toml"),
        include_str!("../../mcp/Cargo.toml"),
    ] {
        assert_eq!(
            manifest
                .lines()
                .filter(|line| line.starts_with("profile-desktop-macos-standalone-memory ="))
                .count(),
            1
        );
        assert!(manifest.contains(
            "profile-desktop-macos-standalone-memory = [\n    \"bm-adapter/profile-desktop-macos-standalone-memory\",\n    \"bm-entry?/profile-desktop-macos-standalone-memory\",\n]"
        ));
    }
}

#[test]
fn long_term_list_command_dispatches_through_memory_runtime() {
    let runtime = runtime();
    let response = dispatch_adapter_command(
        &runtime,
        envelope(
            &runtime,
            AdapterOperation::LongTermList,
            AdapterCommand::LongTermList(MemoryLongTermListRequest {
                query: bm_sdk::LongTermMemoryQuery::default(),
                cursor: None,
                limit: 10,
                view: MemoryLongTermControlView::HostUi,
            }),
        ),
    )
    .expect("dispatch");

    match response {
        AdapterResponse::Accepted {
            request_id,
            audit_id,
            report: AdapterSdkReport::LongTermList(report),
            ..
        } => {
            assert_eq!(request_id, "req-1");
            assert_eq!(audit_id, "audit-1");
            assert_eq!(report.total_visible, 0);
        }
        other => panic!("unexpected response: {other:?}"),
    }
}

fn transcript_attr(
    key: ConversationKey,
    turn_id: impl Into<String>,
    message_id: impl Into<String>,
) -> TranscriptAttrEnvelope {
    TranscriptAttrEnvelope {
        attr_id: "adapter-usage-1".to_string(),
        target: TranscriptAttrTarget {
            key,
            scope: TranscriptAttrScope::Message,
            turn_id: turn_id.into(),
            message_id: Some(message_id.into()),
        },
        key: "host.adapter.model_usage".to_string(),
        value_kind: TranscriptAttrValueKind::JsonObject,
        schema_ref: Some("adapter.model-usage.v1".to_string()),
        value: json!({"input_tokens": 9, "output_tokens": 3, "usage_source": "provider_reported"}),
        visibility: HostRefVisibility::HostUi,
        source: TranscriptAttrSource {
            writer: "adapter-test".to_string(),
            source_kind: TranscriptAttrSourceKind::ProviderReported,
            written_at: 1_800_000_000,
            audit_reason: "adapter transcript attr contract".to_string(),
        },
        governance: TranscriptAttrGovernance {
            max_value_bytes: 4096,
            redaction_policy: TranscriptAttrRedactionPolicy::MetadataSurvivesMask,
            export_allowed: false,
        },
        links: vec![TranscriptAttrLink {
            relation: "model_invocation".to_string(),
            ref_kind: "model_invocation_id".to_string(),
            ref_id: "adapter-model-1".to_string(),
        }],
        created_at: 1_800_000_000,
        updated_at: 1_800_000_000,
    }
}

fn transcript_turn() -> CanonicalTurnDelta {
    CanonicalTurnDelta {
        turn_id: "turn-adapter-1".to_string(),
        conversation: ConversationScope {
            channel: "local".to_string(),
            chat_id: "chat-1".to_string(),
            conversation_id: Some("conversation-a".to_string()),
        },
        subject: bm_sdk::default_agent_subject_id("agent-main"),
        delivery_status: MemoryTurnDeliveryStatus::Delivered,
        source: MemoryTurnSource {
            ingress: bm_sdk::IngressKind::User,
            channel: "local".to_string(),
            provider: Some("adapter".to_string()),
            protocol: MemoryTurnProtocol::Native,
            endpoint: None,
            model_alias: None,
            model_resolved: None,
            request_id: Some("adapter-req-1".to_string()),
            client_conversation_hint: Some("conversation-a".to_string()),
        },
        actor: None,
        input_messages: vec![TranscriptInputMessage::user("adapter user")],
        assistant_messages: vec![bm_sdk::TranscriptAssistantMessage::complete(
            TranscriptInputMessage::assistant("adapter assistant"),
        )],
        tool_observations: Vec::new(),
        external_content_used: false,
        candidate_ids: Vec::new(),
    }
}

fn runtime_with_tool_registry() -> (
    MemoryRuntime,
    AgentToolRegistrySnapshot,
    bm_sdk::MemoryProceduralSubmissionCapability,
) {
    let mut tool = AgentToolDescriptor::compact("pdf.extract", "Extract PDF text", "schema-pdf-v1");
    tool.permission_tags = vec!["filesystem.read".to_string()];
    tool.risk_tags = vec!["external_content".to_string()];
    let registry =
        AgentToolRegistrySnapshot::compact("host-tools", "host", vec![tool], 1_800_000_000);
    let profile = host_test_profile();
    let store = MemoryStoreHandle::open_in_memory(
        StoreBackendConfig::in_memory(profile).expect("store config"),
    )
    .expect("store");
    let runtime = MemoryRuntime::builder()
        .identity(MemoryIdentity::new("agent-main", "owner-default").expect("identity"))
        .scope(MemoryScope::new("local", "chat-1").expect("scope"))
        .store(store.clone())
        .clock(Arc::new(FixedClock))
        .capability_policy(MemoryCapabilityPolicy::strict_profile())
        .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
        .audit_sink(Arc::new(NoopMemoryAuditSink))
        .procedural_applicability_context(
            ProceduralApplicabilityContextV1::try_new(
                None,
                None,
                Some("conversation-a".to_string()),
            )
            .expect("procedural applicability"),
        )
        .agent_tool_registry(registry.clone())
        .build()
        .expect("runtime with tool registry");
    let mut scoped = runtime.scoped_runtime().clone();
    scoped.actor_subject_id = runtime
        .subject_registry()
        .system_governor()
        .unwrap()
        .subject_id
        .clone();
    let governor = MemoryRuntime::builder()
        .identity(runtime.identity().clone())
        .scope(runtime.scope().clone())
        .subject_registry(runtime.subject_registry().clone())
        .scoped_runtime(scoped)
        .store(store)
        .clock(Arc::new(FixedClock))
        .agent_tool_registry(registry.clone())
        .build()
        .unwrap();
    let registered = governor
        .control_procedural_producer(bm_sdk::MemoryProceduralProducerControlRequest {
            operation_id: "adapter-fixture-register-producer".into(),
            expected_revision: None,
            state: bm_sdk::ProceduralProducerStateV1::Active,
            spec: bm_sdk::ProceduralProducerSpecV1 {
                method_evaluators: Vec::new(),
                binding_id: "adapter-fixture".into(),
                scope: bm_sdk::ProceduralProducerScopeV1 {
                    memory_space_id: runtime.memory_space_id().into(),
                    mounted_subject_id: runtime.subject_id().into(),
                    channel_id: runtime.scope().channel.clone(),
                    chat_id: runtime.scope().chat_id.clone(),
                },
                principal: bm_sdk::ProceduralProducerPrincipalV1::LocalCapability {
                    capability_id: "adapter-fixture-local".into(),
                },
                source_authority: bm_sdk::ProceduralProducerSourceAuthorityV1::RuntimeObservation,
                claims: bm_sdk::ProceduralProducerClaimsV1 {
                    method_learning_materials: false,
                    method_adoptions: false,
                    method_task_evaluations: false,
                    execution_facts: true,
                    method_declarations: true,
                    usage_feedback: false,
                    source_classifications: vec![bm_sdk::ProceduralSourceSensitivity::NonPrivate],
                },
                tools: vec![bm_sdk::ProceduralProducerToolV1 {
                    registry_ref: registry.registry_ref(),
                    tool_id: "pdf.extract".into(),
                    schema_fingerprint: "schema-pdf-v1".into(),
                }],
                source_config_ref: "synthetic-adapter-config".into(),
            },
        })
        .unwrap();
    let capability = governor
        .procedural_submission_capability(&registered.binding.revision_ref().unwrap())
        .unwrap();
    (runtime, registry, capability)
}

fn adapter_finalize_report_json(
    runtime: &MemoryRuntime,
    turn: CanonicalTurnDelta,
    learning: PostTurnLearningInputV3,
    capability: Option<&bm_sdk::MemoryProceduralSubmissionCapability>,
) -> serde_json::Value {
    let lease = runtime.acquire_runtime_budget_lease().unwrap();
    let response = dispatch_adapter_command_with_services(
        runtime,
        &lease,
        envelope(
            runtime,
            AdapterOperation::FinalizeTurn,
            AdapterCommand::FinalizeTurn(Box::new(MemoryTurnFinalizeRequest {
                turn,
                learning,
                pressure: PressureLevel::Normal,
                mode_input: RuntimeLifecycleModeInput::default(),
            })),
        ),
        AdapterRuntimeServices {
            http: None,
            llm: None,
            procedural_submission: capability,
        },
    )
    .expect("finalize dispatch");
    let AdapterResponse::Accepted {
        report: AdapterSdkReport::FinalizeTurn(report),
        ..
    } = response
    else {
        panic!("unexpected finalize response: {response:?}");
    };
    serde_json::to_value(report).expect("serialize adapter finalize report")
}

#[test]
fn transcript_attr_write_command_dispatches_through_memory_runtime() {
    let runtime = runtime();
    let key = ConversationKey::new(runtime.memory_space_id(), "local", "conversation-a").unwrap();
    runtime
        .commit_transcript(MemoryTranscriptCommitRequest {
            turn: transcript_turn(),
            host_refs: Vec::new(),
        })
        .expect("commit transcript");
    let replay = runtime
        .replay_transcript(MemoryTranscriptReplayRequest {
            memory_space_id: key.memory_space_id.clone(),
            channel_id: key.channel_id.clone(),
            conversation_id: key.conversation_id.clone(),
            limit: 10,
            cursor: None,
            view: TranscriptReplayView::RawOwnerOnly,
        })
        .expect("replay transcript");
    let turn = &replay.slice.turns[0];
    let message_id = turn
        .assistant_messages
        .first()
        .expect("assistant message")
        .message
        .message_id
        .clone();

    let attr = transcript_attr(key.clone(), turn.turn_id.clone(), message_id);
    let response = dispatch_adapter_command(
        &runtime,
        envelope(
            &runtime,
            AdapterOperation::TranscriptAttrWrite,
            AdapterCommand::TranscriptAttrWrite(MemoryTranscriptAttrWriteRequest {
                memory_space_id: key.memory_space_id,
                channel_id: key.channel_id,
                conversation_id: key.conversation_id,
                attrs: vec![attr],
                idempotency_key: Some("adapter-attr-write-1".to_string()),
                dry_run: false,
            }),
        ),
    )
    .expect("dispatch");

    match response {
        AdapterResponse::Accepted {
            report: AdapterSdkReport::TranscriptAttrWrite(report),
            ..
        } => {
            assert_eq!(report.accepted_attrs.len(), 1);
            assert!(report.rejected_attrs.is_empty());
        }
        other => panic!("unexpected response: {other:?}"),
    }
}

#[test]
fn json_decoder_covers_adapter_memory_operations() {
    let cases = [
        (
            AdapterOperation::Recall,
            r#"{"temporal_operation":{"kind":"current"},"query":"release","limit":2}"#,
        ),
        (
            AdapterOperation::Project,
            r#"{"binding":{"kind":"preview"},"temporal_operation":{"kind":"current"},"user_query":"release","system_max_len":1024,"recent_messages_limit":2}"#,
        ),
        (
            AdapterOperation::Maintain,
            r#"{"user_content":"remember release guard","reply_content":"I will verify artifacts.","tool_calls":0}"#,
        ),
        (
            AdapterOperation::Inspect,
            r#"{"query":"release","system_max_len":1024}"#,
        ),
        (AdapterOperation::Recover, r#"{}"#),
        (
            AdapterOperation::Replay,
            r#"{"chat_id":"chat-1","limit":2}"#,
        ),
        (
            AdapterOperation::LongTermList,
            r#"{"query":{"kind":"project"},"limit":10}"#,
        ),
        (
            AdapterOperation::LongTermPolicy,
            r#"{"operation":{"suppress":{"selector":{"kind":"preference","topic_pattern":"temporary-*"},"duration":"until_manual_resume"}},"reason":"operator suppression"}"#,
        ),
        (
            AdapterOperation::TranscriptAttrWrite,
            r#"{
                "memory_space_id":"memory-space-owner-default",
                "channel_id":"local",
                "conversation_id":"conversation-a",
                "attrs":[],
                "idempotency_key":"attr-write-1",
                "dry_run":true
            }"#,
        ),
        (AdapterOperation::Close, r#"{"reason":"operator close"}"#),
    ];

    for (operation, body) in cases {
        let command = decode_json_adapter_command(operation, body).expect("decode command");
        assert_eq!(command.operation(), operation);
    }

    let finalize_body = json!({
        "turn": transcript_turn(),
        "learning": bm_sdk::PostTurnLearningInputV3::empty()
    })
    .to_string();
    let finalize = decode_json_adapter_command(AdapterOperation::FinalizeTurn, &finalize_body)
        .expect("decode finalize turn command");
    assert_eq!(finalize.operation(), AdapterOperation::FinalizeTurn);

    let incomplete_learning = json!({
        "turn": transcript_turn(),
        "learning": {}
    })
    .to_string();
    let error = decode_json_adapter_command(AdapterOperation::FinalizeTurn, &incomplete_learning)
        .expect_err("typed finalize learning payload must remain strict");
    assert_eq!(error.stage(), "adapter_json_command");
    assert!(error.to_string().contains("tool_call_count"));
}

#[test]
fn projection_and_inspection_require_runtime_owned_render_budget() {
    for (operation, body) in [
        (
            AdapterOperation::Project,
            r#"{"binding":{"kind":"preview"},"temporal_operation":{"kind":"current"},"user_query":"release"}"#,
        ),
        (AdapterOperation::Inspect, r#"{"query":"release"}"#),
    ] {
        let error = decode_json_adapter_command(operation, body)
            .expect_err("adapter must not invent a projection render budget");
        assert!(error.to_string().contains("system_max_len"), "{error}");
    }
}

#[test]
fn json_decoder_rejects_agent_tool_feedback_outside_finalize() {
    let error = decode_json_adapter_command(
        AdapterOperation::Write,
        r#"{
            "tool_usage_feedback": {
                "registry_ref": {
                    "registry_id": "host-tools",
                    "fingerprint": "registry-fp",
                    "scope": "global"
                },
                "observations": [{
                    "observation_id": "obs-1",
                    "registry_id": "host-tools",
                    "tool_id": "pdf.extract",
                    "schema_fingerprint": "schema-pdf-v1",
                    "call_id": "call-1",
                    "task_signature": "extract_pdf_text",
                    "summary": "PDF extraction produced usable text.",
                    "outcome": "succeeded",
                    "error_code": null,
                    "external_content": true,
                    "private_content_used": false,
                    "permission_tags": ["filesystem.read"],
                    "risk_tags": ["external_content"],
                    "started_at": 1800000000,
                    "completed_at": 1800000001
                }],
                "user_visible_result_summary": "PDF extraction worked.",
                "reuse_outcome": "succeeded",
                "operator_note": null
            }
        }"#,
    )
    .expect_err("tool feedback must enter the canonical finalize evidence contract");
    assert!(matches!(
        error,
        bm_sdk::Error::Config {
            stage: "adapter_json_command",
            ..
        }
    ));
}

#[test]
fn maintain_dispatch_uses_injected_runtime_services() {
    let runtime = runtime();
    let mut http = StaticHttpClient;
    let llm = StaticLlmClient;
    let command = decode_json_adapter_command(
        AdapterOperation::Maintain,
        r#"{"user_content":"remember the release process","reply_content":"I will verify artifacts first."}"#,
    )
    .expect("maintain command");

    let lease = runtime
        .acquire_runtime_budget_lease()
        .expect("runtime budget lease");
    let response = dispatch_adapter_command_with_services(
        &runtime,
        &lease,
        envelope(&runtime, AdapterOperation::Maintain, command),
        AdapterRuntimeServices {
            http: Some(&mut http),
            llm: Some(&llm),
            procedural_submission: None,
        },
    )
    .expect("dispatch");

    match response {
        AdapterResponse::Accepted {
            report: AdapterSdkReport::Maintain(report),
            ..
        } => {
            assert!(report.report.is_some());
        }
        other => panic!("unexpected response: {other:?}"),
    }
}

#[test]
fn finalize_dispatch_queues_governance_even_when_request_services_are_injected() {
    let runtime = runtime();
    let mut http = StaticHttpClient;
    let llm = StaticLlmClient;
    let command = decode_json_adapter_command(
        AdapterOperation::FinalizeTurn,
        &json!({
            "turn": transcript_turn(),
            "learning": bm_sdk::PostTurnLearningInputV3::empty()
        })
        .to_string(),
    )
    .expect("finalize command");
    let lease = runtime
        .acquire_runtime_budget_lease()
        .expect("runtime budget lease");
    let response = dispatch_adapter_command_with_services(
        &runtime,
        &lease,
        envelope(&runtime, AdapterOperation::FinalizeTurn, command),
        AdapterRuntimeServices {
            http: Some(&mut http),
            llm: Some(&llm),
            procedural_submission: None,
        },
    )
    .expect("dispatch");

    match response {
        AdapterResponse::Accepted {
            report: AdapterSdkReport::FinalizeTurn(report),
            ..
        } => {
            assert!(!report.maintenance_performed);
            assert_eq!(
                report.memory_consolidation.state,
                bm_sdk::MemoryConsolidationState::Queued
            );
            assert!(report.memory_consolidation.job_id.is_some());
        }
        other => panic!("unexpected response: {other:?}"),
    }
}

#[test]
fn finalize_report_serializes_distinct_procedural_learning_intent() {
    let no_feedback_runtime = runtime();
    let no_feedback = adapter_finalize_report_json(
        &no_feedback_runtime,
        transcript_turn(),
        PostTurnLearningInputV3::empty(),
        None,
    );
    assert_eq!(no_feedback["proceduralLearning"]["state"], "not_scheduled");
    assert!(no_feedback["proceduralLearning"]["jobId"].is_null());
    assert_eq!(
        no_feedback["proceduralLearning"]["reason"],
        "no_actionable_procedural_feedback"
    );

    let (queued_runtime, registry, capability) = runtime_with_tool_registry();
    let observation = ToolExecutionFactV1 {
        observation_id: "adapter-tool-observation-1".to_string(),
        call_id: "adapter-tool-call-1".to_string(),
        outcome: ToolExecutionOutcome::Succeeded,
        source_sensitivity: bm_sdk::ProceduralSourceSensitivity::NonPrivate,
        started_at: Some(1_800_000_000),
        completed_at: Some(1_800_000_000),
    };
    let mut queued_turn = transcript_turn();
    queued_turn.turn_id = "turn-adapter-procedural-1".to_string();
    queued_turn.source.request_id = Some("adapter-req-procedural-1".to_string());
    queued_turn.tool_observations = vec![ToolObservationDigest {
        observation_id: observation.observation_id.clone(),
        call_id: observation.call_id.clone(),
        tool_name: "pdf.extract".into(),
        summary: "Synthetic PDF execution outcome".into(),
        external_content: false,
    }];
    queued_turn.external_content_used = true;
    let queued = adapter_finalize_report_json(
        &queued_runtime,
        queued_turn,
        PostTurnLearningInputV3 {
            method_learning_inputs: Vec::new(),
            method_adoptions: Vec::new(),
            method_task_evaluations: Vec::new(),
            tool_call_count: 1,
            selection_receipt: None,
            runtime_skill_feedback: Vec::new(),
            agent_skill_feedback: Vec::new(),
            task_learning_feedback: Vec::new(),
            agent_tool_feedback: vec![AgentToolUsageFeedbackV3 {
                registry_ref: registry.registry_ref(),
                tool_id: "pdf.extract".into(),
                schema_fingerprint: "schema-pdf-v1".into(),
                execution_facts: vec![observation],
                method_evidence: Vec::new(),
            }],
            human_confirmation_operation_id: None,
        },
        Some(&capability),
    );
    assert_eq!(queued["proceduralLearning"]["state"], "queued");
    assert!(queued["proceduralLearning"]["jobId"]
        .as_str()
        .is_some_and(|job_id| !job_id.is_empty()));
    assert!(queued["proceduralLearning"]["reason"]
        .as_str()
        .is_some_and(|reason| !reason.is_empty()));
    assert_ne!(
        queued["proceduralLearning"]["jobId"],
        queued["memoryConsolidation"]["jobId"]
    );
}

struct StaticHttpClient;

impl LlmHttpClient for StaticHttpClient {
    fn do_post(
        &mut self,
        _url: &str,
        _headers: &[(&str, &str)],
        _body: &[u8],
    ) -> bm_sdk::Result<(u16, ResponseBody)> {
        Ok((200, ResponseBody::Heap(Vec::new())))
    }
}

struct StaticLlmClient;

impl LlmClient for StaticLlmClient {
    fn model_compat(&self) -> LlmModelCompat {
        LlmModelCompat::default()
    }

    fn chat(
        &self,
        _http: &mut dyn LlmHttpClient,
        _system: &str,
        _messages: &[Message],
        _tools: Option<&[ToolSpec]>,
        _tool_choice: ToolChoicePolicy,
    ) -> bm_sdk::Result<LlmResponse> {
        Ok(LlmResponse {
            content: "Summary: release safety".to_string(),
            stop_reason: StopReason::EndTurn,
            tool_calls: None,
        })
    }
}

#[test]
fn adapter_crate_manifest_has_no_direct_core_or_store_dependency() {
    let manifest = std::fs::read_to_string(format!("{}/Cargo.toml", env!("CARGO_MANIFEST_DIR")))
        .expect("manifest");
    let dependencies = manifest
        .split("[dependencies]")
        .nth(1)
        .unwrap_or_default()
        .split('[')
        .next()
        .unwrap_or_default();

    assert!(!dependencies.contains("bm-core"));
    assert!(!dependencies.contains("bm-store"));
    assert!(dependencies.contains("bm-sdk"));
}

#[test]
fn policy_mutation_safe_result_returns_exact_identity_for_management() {
    let runtime = runtime();
    let command = decode_json_adapter_command(AdapterOperation::LongTermPolicy,
        r#"{"operation":{"suppress":{"selector":{"kind":"preference","topic_pattern":"temporary-*"},"duration":"until_manual_resume"}},"reason":"synthetic policy management"}"#).unwrap();
    let response = dispatch_adapter_command(
        &runtime,
        envelope(&runtime, AdapterOperation::LongTermPolicy, command),
    )
    .unwrap();
    let AdapterResponse::Accepted {
        report,
        receipt: Some(_),
        ..
    } = response
    else {
        panic!("policy creation requires receipt and safe report");
    };
    let safe = report
        .governed_safe_report()
        .expect("all thin transports receive policy identity");
    let value = serde_json::to_value(safe).unwrap();
    assert_eq!(value["operation"], "long_term_policy");
    assert_eq!(value["report"]["accepted"], true);
    let id = value["report"]["policy_id"].as_str().unwrap();
    let detail = runtime
        .get_memory_governance_policy(bm_sdk::MemoryLongTermPolicyDetailRequest {
            policy_id: id.into(),
        })
        .unwrap();
    assert_eq!(detail.policy.unwrap().policy.policy_id, id);
}

#[test]
fn project_command_schema_decodes_and_dispatches_external_grounded_snippets() {
    let schema = bm_adapter::governed_adapter_json_command_schema(AdapterOperation::Project)
        .expect("project schema");
    assert!(schema.field_names.contains(&"external_grounded_snippets"));

    let bad_snippet_json = r#"{
        "binding":{"kind":"preview"},
        "temporal_operation":{"kind":"current"},
        "user_query":"q",
        "system_max_len":4096,
        "external_grounded_snippets":[{"snippet_id":"s1","source_system":"rag","content":"ok","unexpected":true}]
    }"#;
    assert!(decode_json_adapter_command(AdapterOperation::Project, bad_snippet_json).is_err());

    let valid_json = r#"{
        "binding":{"kind":"preview"},
        "temporal_operation":{"kind":"current"},
        "user_query":"refund rules",
        "system_max_len":4096,
        "external_grounded_snippets":[{
            "snippet_id":"ext-adapter-1",
            "source_system":"dify",
            "collection_id":"faq",
            "title":"Adapter FAQ",
            "locator":"dify://faq/1",
            "content":"Adapter external_rag_marker_only snippet content.",
            "relevance_score_bps":8800,
            "observed_at":1800000000
        }]
    }"#;
    let command = decode_json_adapter_command(AdapterOperation::Project, valid_json)
        .expect("decode project with external snippets");
    assert!(matches!(
        command,
        AdapterCommand::ProjectWithExternalSnippets { .. }
    ));

    let runtime = runtime();
    let response = dispatch_adapter_command(
        &runtime,
        envelope(&runtime, AdapterOperation::Project, command),
    )
    .expect("dispatch project with external snippets");
    let AdapterResponse::Accepted { report, .. } = response else {
        panic!("expected accepted project response");
    };
    let safe = report.governed_safe_report().expect("safe report");
    let safe_json = serde_json::to_string(&safe).unwrap();
    assert!(!safe_json.contains("external_rag_marker_only"));
}

#[test]
fn evidence_document_list_and_replace_logical_roundtrip_pure_data_through_adapter() {
    let runtime = runtime();
    let list_cmd = decode_json_adapter_command(
        AdapterOperation::EvidenceDocumentList,
        r#"{"memory_space_id":"space:owner-default","include_expired":true,"limit":16}"#,
    )
    .expect("decode evidence document list");
    assert!(matches!(list_cmd, AdapterCommand::EvidenceDocumentList(_)));
    let list_res = dispatch_adapter_command(
        &runtime,
        envelope(&runtime, AdapterOperation::EvidenceDocumentList, list_cmd),
    )
    .expect("dispatch evidence document list");
    let AdapterResponse::Accepted { report, .. } = list_res else {
        panic!("expected accepted list response");
    };
    let safe = report.governed_safe_report().expect("safe list report");
    let safe_json = serde_json::to_value(safe).unwrap();
    assert_eq!(safe_json["operation"], "evidence_document_list");
    assert_eq!(safe_json["report"]["total_matched"], 0);

    let replace_cmd = decode_json_adapter_command(
        AdapterOperation::EvidenceDocumentReplaceLogical,
        r#"{"memory_space_id":"space:owner-default","scope":"subject_private","logical_document_id":"logical:empty","parts":[]}"#,
    )
    .expect("decode replace logical");
    assert!(matches!(
        replace_cmd,
        AdapterCommand::EvidenceDocumentReplaceLogical(_)
    ));
    let replace_res = dispatch_adapter_command(
        &runtime,
        envelope(
            &runtime,
            AdapterOperation::EvidenceDocumentReplaceLogical,
            replace_cmd,
        ),
    )
    .expect("dispatch replace logical");
    let AdapterResponse::Accepted { report, .. } = replace_res else {
        panic!("expected accepted replace response");
    };
    let safe = report.governed_safe_report().expect("safe replace report");
    let safe_json = serde_json::to_value(safe).unwrap();
    assert_eq!(safe_json["operation"], "evidence_document_replace_logical");
    assert_eq!(safe_json["report"]["accepted"], true);
    assert_eq!(safe_json["report"]["transactions_committed"], 0);
}

#[test]
fn render_accepted_json_preserves_long_term_and_conversation_fields_and_receipt_presence() {
    let runtime = runtime();
    let seed = MemoryWriteRequest::LongTermExtraction {
        extraction: bm_sdk::ParsedLongTermMemoryExtraction {
            upserts: vec![bm_sdk::LongTermMemoryDraft {
                kind: LongTermMemoryKind::Fact,
                topic: "render_test".to_string(),
                content: "Adapter safe renderer preserves long-term fields.".to_string(),
                keywords: vec!["adapter".to_string(), "render".to_string()],
                privacy: MemoryPrivacyClass::SharedWithSubject,
                source_chat_id: Some("chat-1".to_string()),
                source_type: None,
                source_scope: None,
                subject_visibility: MemorySubjectVisibilityPolicy::AllSubjects,
                provenance: bm_sdk::LongTermMemoryProvenance {
                    source_authority: MemoryEvidenceAuthority::ProgramMemoryCanonical,
                    semantic_judgment_source: Some(MemorySemanticJudgmentSource::RuntimeGate),
                },
                confidence: None,
                freshness: None,
                stale_hint: None,
                supporting_citations: vec!["adapter contract test".to_string()],
                canonical_entities: Vec::new(),
                evidence_count: Some(1),
                observed_at: Some(1_800_000_000),
                source_revision: Some(1),
                governed_evidence_refs: Vec::new(),
            }],
            deletes: Vec::new(),
            skill_writes: Vec::new(),
        },
    };
    runtime.write(seed).expect("seed long-term record");

    let list_res = dispatch_adapter_command(
        &runtime,
        envelope(
            &runtime,
            AdapterOperation::LongTermList,
            AdapterCommand::LongTermList(MemoryLongTermListRequest {
                query: bm_sdk::LongTermMemoryQuery::default(),
                cursor: None,
                limit: 10,
                view: MemoryLongTermControlView::HostUi,
            }),
        ),
    )
    .expect("dispatch list");
    let AdapterResponse::Accepted {
        report: list_report,
        receipt: None,
        ..
    } = list_res
    else {
        panic!("expected accepted long_term_list without receipt");
    };
    let list_json = list_report.render_accepted_json(None).unwrap();
    assert_eq!(list_json["status"], "accepted");
    assert_eq!(list_json["total_visible"], 1);
    assert!(list_json.get("receipt").is_none());
    let record_id = list_json["records"][0]["record"]["id"]
        .as_str()
        .expect("listed record id")
        .to_string();

    let detail_res = dispatch_adapter_command(
        &runtime,
        envelope(
            &runtime,
            AdapterOperation::LongTermDetail,
            AdapterCommand::LongTermDetail(bm_sdk::MemoryLongTermDetailRequest {
                target: bm_sdk::MemoryLongTermTarget::RecordId(record_id.clone()),
                view: MemoryLongTermControlView::HostUi,
            }),
        ),
    )
    .expect("dispatch detail");
    let AdapterResponse::Accepted {
        report: detail_report,
        receipt: None,
        ..
    } = detail_res
    else {
        panic!("expected accepted long_term_detail");
    };
    let detail_json = detail_report.render_accepted_json(None).unwrap();
    assert_eq!(detail_json["status"], "accepted");
    assert_eq!(detail_json["record"]["id"], record_id);
    assert!(detail_json["revisions"].is_array());
    assert!(detail_json.get("receipt").is_none());

    let mutate_res = dispatch_adapter_command(
        &runtime,
        envelope(
            &runtime,
            AdapterOperation::LongTermMutate,
            AdapterCommand::LongTermMutate(Box::new(bm_sdk::MemoryLongTermMutationRequest {
                operation: bm_sdk::MemoryLongTermMutation::Delete {
                    target: bm_sdk::MemoryLongTermTarget::RecordId(record_id),
                },
                reason: "adapter render_accepted_json contract".to_string(),
                dry_run: false,
                mode_input: RuntimeLifecycleModeInput::default(),
            })),
        ),
    )
    .expect("dispatch mutate");
    let AdapterResponse::Accepted {
        report: mutate_report,
        receipt: Some(mutate_receipt),
        ..
    } = mutate_res
    else {
        panic!("expected accepted long_term_mutate with receipt");
    };
    let mutate_json = mutate_report
        .render_accepted_json(Some(&mutate_receipt))
        .unwrap();
    assert_eq!(mutate_json["status"], "accepted");
    assert_eq!(mutate_json["accepted"], true);
    assert!(mutate_json["affected_records"].is_array());
    assert!(mutate_json["receipt"].is_object());

    let conv_cmd = decode_json_adapter_command(AdapterOperation::ListConversations, "{}").unwrap();
    let conv_res = dispatch_adapter_command(
        &runtime,
        envelope(&runtime, AdapterOperation::ListConversations, conv_cmd),
    )
    .expect("dispatch list_conversations");
    let AdapterResponse::Accepted {
        report: conv_report,
        receipt: None,
        ..
    } = conv_res
    else {
        panic!("expected accepted list_conversations");
    };
    let conv_json = conv_report.render_accepted_json(None).unwrap();
    assert_eq!(conv_json["status"], "accepted");
    assert!(conv_json["result"]["conversations"].is_array());
    assert!(conv_json.get("receipt").is_none());

    let policy_cmd = decode_json_adapter_command(
        AdapterOperation::LongTermPolicy,
        r#"{"operation":{"suppress":{"selector":{"kind":"preference","topic_pattern":"temp-*"},"duration":"until_manual_resume"}},"reason":"render_accepted_json policy check"}"#,
    )
    .unwrap();
    let policy_res = dispatch_adapter_command(
        &runtime,
        envelope(&runtime, AdapterOperation::LongTermPolicy, policy_cmd),
    )
    .expect("dispatch policy");
    let AdapterResponse::Accepted {
        report: policy_report,
        receipt: Some(policy_receipt),
        ..
    } = policy_res
    else {
        panic!("expected accepted long_term_policy with receipt");
    };
    let policy_json = policy_report
        .render_accepted_json(Some(&policy_receipt))
        .unwrap();
    assert_eq!(policy_json["status"], "accepted");
    assert_eq!(policy_json["result"]["operation"], "long_term_policy");
    assert!(policy_json["receipt"].is_object());
}

#[test]
fn v32_durable_turn_ops_enforce_receipts_and_multi_view_transport_policy() {
    let runtime = runtime();

    let create_cmd = decode_json_adapter_command(
        AdapterOperation::CreateConversation,
        r#"{"conversation_id":"conv-u5a","title":"Unified U5A"}"#,
    )
    .expect("decode create_conversation");
    let mut create_env = envelope(&runtime, AdapterOperation::CreateConversation, create_cmd);
    create_env.mutation_operation_id = Some("op-create-u5a".to_string());
    let first = dispatch_adapter_command(&runtime, create_env).expect("create_conversation");
    let AdapterResponse::Accepted {
        report: AdapterSdkReport::CreateConversation(meta),
        receipt: Some(first_receipt),
        ..
    } = first
    else {
        panic!("expected accepted create_conversation with durable receipt");
    };
    assert_eq!(meta.title.as_deref(), Some("Unified U5A"));

    let replay_cmd = decode_json_adapter_command(
        AdapterOperation::CreateConversation,
        r#"{"conversation_id":"conv-u5a","title":"Unified U5A"}"#,
    )
    .expect("decode replay");
    let mut replay_env = envelope(&runtime, AdapterOperation::CreateConversation, replay_cmd);
    replay_env.mutation_operation_id = Some("op-create-u5a".to_string());
    let replayed = dispatch_adapter_command(&runtime, replay_env).expect("replay");
    let AdapterResponse::Replayed {
        receipt: replay_receipt,
        ..
    } = replayed
    else {
        panic!("expected replayed create_conversation");
    };
    assert_eq!(first_receipt, replay_receipt);

    let conflict_cmd = decode_json_adapter_command(
        AdapterOperation::CreateConversation,
        r#"{"conversation_id":"conv-u5a","title":"Different Title"}"#,
    )
    .expect("decode conflict");
    let mut conflict_env = envelope(&runtime, AdapterOperation::CreateConversation, conflict_cmd);
    conflict_env.mutation_operation_id = Some("op-create-u5a".to_string());
    let conflict = dispatch_adapter_command(&runtime, conflict_env).expect("conflict");
    assert!(matches!(
        conflict,
        AdapterResponse::Rejected {
            error_key: AdapterErrorKey::MutationOperationConflict,
            ..
        }
    ));

    let host_list_cmd =
        decode_json_adapter_command(AdapterOperation::ListConversations, r#"{"view":"host_ui"}"#)
            .expect("decode host_ui list_conversations");
    let mut host_env = envelope(&runtime, AdapterOperation::ListConversations, host_list_cmd);
    host_env.transport = TransportKind::Http;
    assert!(matches!(
        dispatch_adapter_command(&runtime, host_env).expect("host_ui list"),
        AdapterResponse::Accepted { .. }
    ));

    let mcp_list_cmd =
        decode_json_adapter_command(AdapterOperation::ListConversations, r#"{"view":"host_ui"}"#)
            .expect("decode mcp host_ui list_conversations");
    let mut mcp_env = envelope(&runtime, AdapterOperation::ListConversations, mcp_list_cmd);
    mcp_env.transport = TransportKind::Mcp;
    let err = dispatch_adapter_command(&runtime, mcp_env)
        .expect_err("mcp transport must reject host_ui view");
    assert_eq!(err.stage(), "transcript_view_policy");
}

#[test]
fn adapter_dispatch_maps_capability_unavailable_to_structured_rejection() {
    let store = MemoryStoreHandle::open_in_memory(
        StoreBackendConfig::in_memory(host_test_profile()).expect("config"),
    )
    .expect("store");
    let mut policy = MemoryCapabilityPolicy::strict_profile();
    policy.communication_adapter_enabled = true;
    policy.transcript_search_enabled = false;
    let runtime = MemoryRuntime::builder()
        .identity(MemoryIdentity::new("agent-main", "owner-default").expect("identity"))
        .scope(MemoryScope::new("local", "chat-1").expect("scope"))
        .store(store)
        .clock(Arc::new(FixedClock))
        .capability_policy(policy)
        .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
        .audit_sink(Arc::new(NoopMemoryAuditSink))
        .build()
        .expect("build runtime");

    let search_cmd = decode_json_adapter_command(
        AdapterOperation::SearchTranscripts,
        r#"{"query_text":"needle","sort":"relevance_then_observed_at","lifecycle":"active_only","limit":4,"view":"host_ui"}"#,
    )
    .expect("decode search command");
    let mut env = envelope(&runtime, AdapterOperation::SearchTranscripts, search_cmd);
    env.transport = TransportKind::Http;
    let resp = dispatch_adapter_command(&runtime, env)
        .expect("capability unavailable must become AdapterResponse::Rejected");
    match resp {
        AdapterResponse::Rejected {
            error_key, reason, ..
        } => {
            assert_eq!(error_key, AdapterErrorKey::UnsupportedOperation);
            assert!(reason.contains("disabled_by_policy"), "{reason}");
        }
        other => panic!("expected Rejected, got {other:?}"),
    }
}
