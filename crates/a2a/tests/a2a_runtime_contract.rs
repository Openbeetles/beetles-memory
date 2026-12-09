#![cfg(feature = "bridge-http")]

mod support;

use bm_a2a::{A2aPeerCapability, A2aRuntimeMessage};
use bm_entry::{
    EntryAuthConfig, EntryIdempotencyConfig, EntryIdentity, EntryRuntime, EntryRuntimeConfig,
    EntryScope, EntryTransportConfig,
};
use bm_sdk::{
    LongTermMemoryKind, MemoryCandidateContent, MemoryCandidateSemanticDecision,
    MemoryCandidateSemanticJudgment, MemoryCandidateTarget, MemoryCapabilityPolicy,
    MemoryEvidenceAuthority, MemoryPrivacyClass, MemoryPrivacyPolicy, MemorySemanticJudgmentSource,
    MemorySubjectVisibilityPolicy, MemoryWriteCandidate, MemoryWriteRequest, ProfileId,
    StoreBackendConfig,
};

fn native_runtime_profile() -> ProfileId {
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
        ProfileId::LinuxDeviceStandaloneMemory
    }
}

fn runtime() -> EntryRuntime {
    let mut capability = MemoryCapabilityPolicy::strict_profile();
    capability.communication_adapter_enabled = true;
    EntryRuntime::open(EntryRuntimeConfig {
        identity: EntryIdentity {
            agent_id: "a2a-agent".to_string(),
            owner_id: "owner-default".to_string(),
        },
        scope: EntryScope {
            conversation_id: None,
            channel: "a2a".to_string(),
            chat_id: "chat-1".to_string(),
        },
        store: StoreBackendConfig::in_memory(native_runtime_profile())
            .expect("store config")
            .with_fsync(false),
        transports: EntryTransportConfig::all_enabled(),
        auth: EntryAuthConfig::disabled_for_local(),
        idempotency: EntryIdempotencyConfig { max_keys: 64 },
        privacy: MemoryPrivacyPolicy::standard_private_boundary(),
        capability,
    })
    .expect("entry runtime")
}

#[test]
fn a2a_bridge_feature_enables_entry_governance_model_client() {
    assert!(bm_entry::entry_governance_model_client_compiled());
}

fn write_payload(name: &str, summary: &str) -> String {
    let target = MemoryCandidateTarget::LongTermMemory {
        kind: LongTermMemoryKind::Fact,
        topic: "a2a factual transport".to_string(),
    };
    serde_json::to_string(&MemoryWriteRequest::Candidates {
        candidates: vec![MemoryWriteCandidate {
            candidate_id: name.to_string(),
            authority: MemoryEvidenceAuthority::ProgramMemoryCanonical,
            target: target.clone(),
            long_term_subject_visibility: Some(MemorySubjectVisibilityPolicy::AllSubjects),
            privacy: MemoryPrivacyClass::SharedWithSubject,
            content: MemoryCandidateContent::Text {
                topic: "a2a factual transport".to_string(),
                body: summary.to_string(),
                keywords: vec!["a2a".to_string(), "factual".to_string()],
            },
            evidence_refs: vec!["synthetic:a2a-factual-transport".to_string()],
            canonical_entities: Vec::new(),
            semantic_judgment: Some(MemoryCandidateSemanticJudgment {
                source: MemorySemanticJudgmentSource::RuntimeGate,
                decision: MemoryCandidateSemanticDecision::Accept,
                governed_target: Some(target),
                reason: "typed factual A2A transport contract".to_string(),
            }),
            governed_evidence_refs: Vec::new(),
        }],
    })
    .expect("serialize factual A2A write")
}

fn finalize_payload() -> String {
    serde_json::json!({
        "turn": {
            "turn_id": "turn-a2a-pl1d",
            "conversation": {
                "channel": "a2a",
                "chat_id": "chat-1",
                "conversation_id": "conversation-a2a-pl1d"
            },
            "subject": "agent:a2a-agent",
            "delivery_status": "delivered",
            "source": {
                "ingress": "user",
                "channel": "a2a",
                "provider": null,
                "protocol": "native",
                "endpoint": "memory_finalize_turn_request",
                "model_alias": null,
                "model_resolved": null,
                "request_id": "request-a2a-pl1d",
                "client_conversation_hint": "conversation-a2a-pl1d"
            },
            "input_messages": [{
                "role": "user",
                "content": "A2A queued contract",
                "authority": "user_asserted",
                "observed_at": 1,
                "speaker_id": "user",
                "speaker_kind": "human"
            }],
            "assistant_messages": [{
                "settlement": "complete",
                "message": {
                    "role": "assistant",
                    "content": "acknowledged",
                    "authority": "assistant_utterance",
                    "observed_at": 1,
                    "speaker_id": "agent",
                    "speaker_kind": "llm_agent"
                }
            }],
            "external_content_used": false
        },
        "learning": bm_sdk::PostTurnLearningInputV3::empty()
    })
    .to_string()
}

#[test]
fn a2a_finalize_returns_typed_queued_report() {
    let runtime = runtime();
    let response = support::bridge("bridge-finalize")
        .handle_in_process_request(
            &runtime,
            "a2a-finalize-principal",
            A2aRuntimeMessage::json("memory_finalize_turn_request", finalize_payload()),
        )
        .expect("A2A finalize");
    let value: serde_json::Value =
        serde_json::from_str(&response.payload).expect("A2A finalize response");
    assert_eq!(value["operation"], "finalize_turn");
    assert_eq!(value["result"]["memoryConsolidation"]["state"], "queued");
    assert!(value["result"]["memoryConsolidation"]["jobId"].is_string());
}

fn response_status(response: &bm_a2a::A2aRuntimeResponse) -> String {
    let payload: serde_json::Value =
        serde_json::from_str(&response.payload).expect("A2A response JSON");
    payload["status"]
        .as_str()
        .expect("A2A response status")
        .to_string()
}

#[test]
fn a2a_factual_positive_and_procedural_rejection_share_the_sdk_authority() {
    let runtime = runtime();
    let bridge = support::bridge("wire-authority");
    let positive = write_payload("wire-fact", "A real factual A2A write is retained.");
    let response = bridge
        .handle_in_process_request(
            &runtime,
            "wire-principal",
            A2aRuntimeMessage::json("memory_write_candidate", positive.clone())
                .with_idempotency_key("wire-fact-operation"),
        )
        .unwrap();
    assert_eq!(
        response_status(&response),
        "accepted",
        "{}",
        response.payload
    );
    let value: serde_json::Value = serde_json::from_str(&response.payload).unwrap();
    assert_eq!(value["changed"], 1);
    let MemoryWriteRequest::Candidates { mut candidates } =
        serde_json::from_str(&positive).unwrap()
    else {
        panic!("candidate fixture")
    };
    candidates[0].target = MemoryCandidateTarget::ProceduralMemory {
        name: "runtime_skill__forbidden".into(),
        topic: "forbidden".into(),
    };
    candidates[0].long_term_subject_visibility = None;
    let denied = serde_json::to_string(&MemoryWriteRequest::Candidates { candidates }).unwrap();
    #[cfg(any(
        feature = "profile-desktop-macos-dev-full",
        feature = "profile-desktop-windows-dev-full",
        feature = "profile-server-linux-dev-full"
    ))]
    let before = runtime
        .runtime()
        .replay_harness()
        .export_store_snapshot()
        .unwrap();
    let response = bridge
        .handle_in_process_request(
            &runtime,
            "wire-principal",
            A2aRuntimeMessage::json("memory_write_candidate", denied)
                .with_idempotency_key("wire-denied-operation"),
        )
        .expect_err("typed SDK authority rejection");
    let bm_sdk::Error::Other { source, .. } = response else {
        panic!("typed SDK authority rejection");
    };
    assert_eq!(
        source
            .downcast_ref::<bm_sdk::ProceduralLearningSdkError>()
            .unwrap()
            .key,
        bm_sdk::ProceduralLearningErrorKeyV1::TransitionRequiresGovernance
    );
    #[cfg(any(
        feature = "profile-desktop-macos-dev-full",
        feature = "profile-desktop-windows-dev-full",
        feature = "profile-server-linux-dev-full"
    ))]
    assert!(
        runtime
            .runtime()
            .replay_harness()
            .export_store_snapshot()
            .unwrap()
            == before,
        "A2A denied write must preserve all Store documents and events"
    );
}

fn assert_exact_governed_result(payload: &str) {
    let value: serde_json::Value = serde_json::from_str(payload).expect("governed response JSON");
    let result = value["result"].clone();
    let dto: bm_adapter::AdapterGovernedSafeReportV1 =
        serde_json::from_value(result.clone()).expect("strict adapter governed safe DTO");
    assert_eq!(
        serde_json::to_value(dto).expect("serialize adapter governed safe DTO"),
        result
    );
}

#[test]
fn a2a_durable_write_without_caller_operation_key_fails_closed() {
    let runtime = runtime();
    let bridge = support::bridge("bridge-auto");

    let first = bridge
        .handle_in_process_request(
            &runtime,
            "a2a-in-process-principal",
            A2aRuntimeMessage::json(
                "memory_write_candidate",
                write_payload("runtime_skill__a2a_auto_first", "first automatic write"),
            ),
        )
        .expect("first write");
    let second = bridge
        .handle_in_process_request(
            &runtime,
            "a2a-in-process-principal",
            A2aRuntimeMessage::json(
                "memory_write_candidate",
                write_payload("runtime_skill__a2a_auto_second", "second automatic write"),
            ),
        )
        .expect("second write");

    assert_eq!(response_status(&first), "rejected");
    assert_eq!(response_status(&second), "rejected");
    assert!(
        first.payload.contains("mutation_operation_id"),
        "{}",
        first.payload
    );
    assert!(
        second.payload.contains("mutation_operation_id"),
        "{}",
        second.payload
    );
}

#[test]
fn a2a_capabilities_expose_mutation_reliability_and_receipt_policy() {
    let runtime = runtime();
    let bridge = support::bridge("bridge-capabilities");
    let response = bridge
        .handle_in_process_request(
            &runtime,
            "a2a-in-process-principal",
            A2aRuntimeMessage::json("memory_capabilities_request", "{}"),
        )
        .expect("A2A capabilities");

    assert_eq!(response_status(&response), "accepted");
    assert!(
        response.payload.contains("mutation_operation_inventory"),
        "{}",
        response.payload
    );
    assert!(
        response.payload.contains("mutation_receipt_policy"),
        "{}",
        response.payload
    );
    assert!(
        !response.payload.contains("\"receipt\""),
        "{}",
        response.payload
    );
}

#[test]
fn a2a_explicit_identity_replays_same_payload_and_rejects_conflict() {
    let runtime = runtime();
    let initial_bridge = support::bridge("bridge-explicit");
    let retry_bridge = support::bridge("bridge-explicit-retry");
    let payload = write_payload("runtime_skill__a2a_explicit", "stable payload");

    let first = initial_bridge
        .handle_in_process_request(
            &runtime,
            "a2a-in-process-principal",
            A2aRuntimeMessage::json("memory_write_candidate", payload.clone())
                .with_idempotency_key("a2a-caller-key"),
        )
        .expect("first write");
    let replay = retry_bridge
        .handle_in_process_request(
            &runtime,
            "a2a-in-process-principal",
            A2aRuntimeMessage::json("memory_write_candidate", payload)
                .with_idempotency_key("a2a-caller-key"),
        )
        .expect("replay write");
    let conflict = retry_bridge
        .handle_in_process_request(
            &runtime,
            "a2a-in-process-principal",
            A2aRuntimeMessage::json(
                "memory_write_candidate",
                write_payload("runtime_skill__a2a_conflict", "different payload"),
            )
            .with_idempotency_key("a2a-caller-key"),
        )
        .expect("conflicting write");

    assert_eq!(response_status(&first), "accepted");
    assert_eq!(response_status(&replay), "replayed");
    assert_eq!(response_status(&conflict), "rejected");
    let first_payload: serde_json::Value =
        serde_json::from_str(&first.payload).expect("first A2A response JSON");
    let replay_payload: serde_json::Value =
        serde_json::from_str(&replay.payload).expect("replay A2A response JSON");
    assert!(first_payload["receipt"].is_object(), "{first_payload}");
    assert_eq!(
        first_payload["receipt"]["transaction_id"],
        replay_payload["receipt"]["transaction_id"]
    );
}

#[test]
fn a2a_bridge_peer_capability_only_narrows_local_visibility() {
    let bridge = support::bridge("bridge-1");
    assert!(bridge.merge_peer_visibility(A2aPeerCapability {
        memory_report_visible: true,
    }));
    assert!(!bridge.merge_peer_visibility(A2aPeerCapability {
        memory_report_visible: false,
    }));
}

#[test]
fn a2a_bridge_dispatches_memory_request_without_executor_permissions() {
    let runtime = runtime();
    let bridge = support::bridge("bridge-1");
    let response = bridge
        .handle_in_process_request(
            &runtime,
            "a2a-in-process-principal",
            A2aRuntimeMessage::json(
                "memory_recall_request",
                r#"{"temporal_operation":{"kind":"current"},"query":"release","limit":2}"#,
            ),
        )
        .expect("a2a request");

    assert_eq!(response.kind, "memory_report");
    assert!(!response.permissions.iter().any(|permission| {
        matches!(
            permission,
            bm_a2a::A2aPermission::Executor
                | bm_a2a::A2aPermission::Tool
                | bm_a2a::A2aPermission::Workflow
        )
    }));
    assert!(response.payload.contains("\"status\""));
    assert_exact_governed_result(&response.payload);
}

#[test]
fn a2a_bridge_decodes_declared_memory_operation_messages() {
    let runtime = runtime();
    let bridge = support::bridge("bridge-ops");
    let messages = vec![
        ("memory_write_candidate", write_payload("a2a-declared-write", "A2A declared factual write")),
        (
            "memory_projection_request",
            r#"{"binding":{"kind":"preview"},"temporal_operation":{"kind":"current"},"user_query":"release","system_max_len":1024}"#.to_string(),
        ),
        (
            "memory_long_term_list_request",
            r#"{"query":{},"limit":2}"#.to_string(),
        ),
    ];

    for (name, payload) in messages {
        let message = A2aRuntimeMessage::json(name, payload);
        let message = if name == "memory_write_candidate" {
            message.with_idempotency_key("a2a-declared-write")
        } else {
            message
        };
        let response = bridge
            .handle_in_process_request(&runtime, "a2a-in-process-principal", message)
            .unwrap_or_else(|err| panic!("{name} failed: {err}"));
        assert_eq!(response.kind, "memory_report");
        assert_eq!(
            response_status(&response),
            "accepted",
            "{name}: {}",
            response.payload
        );
        assert!(!response.permissions.iter().any(|permission| {
            matches!(
                permission,
                bm_a2a::A2aPermission::Executor
                    | bm_a2a::A2aPermission::Tool
                    | bm_a2a::A2aPermission::Workflow
            )
        }));
    }
}
