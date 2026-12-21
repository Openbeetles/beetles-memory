use bm_core::budget::{
    compile_runtime_budget, RuntimeBudgetInput, RuntimeStoreMedium, StaticPlatformManifest,
    TranscriptGovernanceBudget,
};
use bm_core::feature_gate::ProfileId;
use bm_core::memory::authorization::LearningControls;
use bm_core::memory::{
    admit_turn_items_batch, build_interrupted_orphan_tool_results_with_items,
    compute_canonical_turn_digest_v3, ActorAttribution, AppendTurnItemsIntent, ConversationKey,
    IngressKind, MemoryTurnProtocol, MemoryTurnSource, PayloadRef, ToolResultItemBody,
    ToolResultOutcome, TranscriptItemInput, TranscriptItemPayload, TranscriptLifecycleState,
    TranscriptRedactionState, TranscriptReplayView, TranscriptTurnHeader, TurnPhase,
};
use bm_core::orchestrator::PressureLevel;
use bm_core::resource::{
    RuntimeResourceProbeSource, RuntimeResourceSnapshot, RuntimeResourceUnavailableReason,
};

fn desktop_budget() -> TranscriptGovernanceBudget {
    let profile = ProfileId::DesktopMacosDevFull;
    let manifest = StaticPlatformManifest::for_profile(profile, RuntimeStoreMedium::VolatileMemory);
    let mut snapshot = RuntimeResourceSnapshot::unavailable(
        100,
        RuntimeResourceProbeSource::StaticManifest,
        RuntimeResourceUnavailableReason::ProbeNotConfigured,
    );
    snapshot.unavailable_reason = None;
    snapshot.stale = false;
    snapshot.ttl_ms = 30_000;
    snapshot.available_parallelism = Some(8);
    snapshot.pressure = PressureLevel::Normal;
    snapshot.memory_total_bytes = Some(manifest.memory_floor_bytes.saturating_mul(4));
    snapshot.memory_available_bytes = Some(manifest.memory_floor_bytes.saturating_mul(3));
    snapshot.storage_total_bytes = Some(manifest.storage_floor_bytes.saturating_mul(4));
    snapshot.storage_available_bytes = Some(manifest.storage_floor_bytes.saturating_mul(3));
    compile_runtime_budget(RuntimeBudgetInput {
        profile,
        resource_snapshot: snapshot,
        static_platform_manifest: manifest,
        provider_model_context_limit: None,
    })
    .transcript_governance_budget
}

fn open_header(key: &ConversationKey, turn_id: &str) -> TranscriptTurnHeader {
    TranscriptTurnHeader {
        key: key.clone(),
        mounted_subject_id: "subject:1".to_string(),
        turn_id: turn_id.to_string(),
        turn_seq: 1,
        turn_phase: TurnPhase::Open,
        parent_turn_id: None,
        supersedes_turn_id: None,
        source: MemoryTurnSource {
            ingress: IngressKind::User,
            channel: key.channel_id.clone(),
            provider: Some("native".to_string()),
            protocol: MemoryTurnProtocol::Native,
            endpoint: None,
            model_alias: None,
            model_resolved: None,
            request_id: None,
            client_conversation_hint: None,
        },
        source_scope: None,
        actor: ActorAttribution::for_subject("subject:1"),
        mounted_relationship_id: None,
        host_refs: Vec::new(),
        first_item_seq: 0,
        last_item_seq: 0,
        item_count: 0,
        open_tool_call_ids: Vec::new(),
        open_seen_tool_call_ids: Vec::new(),
        open_tool_result_digests: Vec::new(),
        lifecycle_state: TranscriptLifecycleState::Active,
        redaction_state: TranscriptRedactionState::RawAvailable,
        external_content_used: false,
        external_content_manifest: None,
        perception_source_uses: Vec::new(),
        learning_ceiling: LearningControls::STANDARD,
        execution_observation: None,
        learning_evidence: None,
        selection_receipt_id: None,
        factual_admission_revision: 1,
        canonical_turn_digest: None,
        settled_summary: None,
        created_at: 100,
        updated_at: 100,
        settled_at: None,
    }
}

fn tool_result_input(duration_ms: Option<u64>) -> TranscriptItemInput {
    TranscriptItemInput::ToolResult {
        call_id: "call-1".to_string(),
        tool_name: "read_file".to_string(),
        outcome: ToolResultOutcome::Succeeded,
        summary: "read ok".to_string(),
        output: "hello world".to_string(),
        exit_code: Some(0),
        duration_ms,
        external_content: false,
        external_spill_hint: None,
        observed_at: 105,
        reply_to_item_id: None,
        actor: None,
    }
}

#[test]
fn tool_result_body_and_input_deserialize_legacy_v35_json_without_duration_ms() {
    let legacy_body = serde_json::json!({
        "call_id": "call-legacy",
        "tool_name": "grep",
        "outcome": "succeeded",
        "summary": "found",
        "output": PayloadRef::inline("hit"),
        "exit_code": 0,
        "external_content": false,
        "content_sha256": "a".repeat(64)
    });
    let body: ToolResultItemBody =
        serde_json::from_value(legacy_body).expect("legacy ToolResultItemBody decodes");
    assert_eq!(body.duration_ms, None);
    let encoded_body = serde_json::to_string(&body).expect("encode body");
    assert!(!encoded_body.contains("duration_ms"));

    let legacy_input = serde_json::json!({
        "kind": "tool_result",
        "call_id": "call-legacy",
        "tool_name": "grep",
        "outcome": "succeeded",
        "summary": "found",
        "output": "hit",
        "exit_code": 0,
        "external_content": false
    });
    let input: TranscriptItemInput =
        serde_json::from_value(legacy_input).expect("legacy TranscriptItemInput decodes");
    match &input {
        TranscriptItemInput::ToolResult { duration_ms, .. } => assert_eq!(*duration_ms, None),
        other => panic!("expected ToolResult, got {other:?}"),
    }
    let encoded_input = serde_json::to_string(&input).expect("encode input");
    assert!(!encoded_input.contains("duration_ms"));

    let unknown_field = serde_json::json!({
        "call_id": "call-legacy",
        "tool_name": "grep",
        "outcome": "succeeded",
        "summary": "found",
        "output": PayloadRef::inline("hit"),
        "external_content": false,
        "content_sha256": "a".repeat(64),
        "unexpected_extra": 1
    });
    assert!(serde_json::from_value::<ToolResultItemBody>(unknown_field).is_err());
}

#[test]
fn admission_orphan_digest_and_append_commitment_respect_duration_ms_contract() {
    let key = ConversationKey::new("space:1", "sdk.direct", "conv-1").unwrap();
    let budget = desktop_budget();

    let mut header_none = open_header(&key, "turn-1");
    let batch_none = admit_turn_items_batch(
        &mut header_none,
        &[tool_result_input(None)],
        1,
        &[],
        &[],
        &budget,
        105,
    )
    .unwrap();

    let mut header_some = open_header(&key, "turn-1");
    let batch_some = admit_turn_items_batch(
        &mut header_some,
        &[tool_result_input(Some(1234))],
        1,
        &[],
        &[],
        &budget,
        105,
    )
    .unwrap();

    match &batch_some.items[0].payload {
        TranscriptItemPayload::ToolResult(body) => assert_eq!(body.duration_ms, Some(1234)),
        other => panic!("expected ToolResult, got {other:?}"),
    }

    // `canonical_turn_digest_v3` preserves Store v35 golden vectors and excludes timing metadata.
    let digest_none = compute_canonical_turn_digest_v3(&header_none, &batch_none.items).unwrap();
    let digest_some = compute_canonical_turn_digest_v3(&header_some, &batch_some.items).unwrap();
    assert_eq!(digest_none, digest_some);

    // `append_commitment` hashes `&self.items` and therefore covers `duration_ms`.
    let make_intent = |duration_ms| AppendTurnItemsIntent {
        key: key.clone(),
        turn_id: "turn-1".to_string(),
        append_op_id: "op-1".to_string(),
        items: vec![tool_result_input(duration_ms)],
        perception_source_uses: Vec::new(),
        external_content_manifest: None,
        now_secs: 105,
    };
    let c_none = make_intent(None).append_commitment(None).unwrap();
    let c_1234 = make_intent(Some(1234)).append_commitment(None).unwrap();
    let c_5678 = make_intent(Some(5678)).append_commitment(None).unwrap();
    assert_ne!(c_none, c_1234);
    assert_ne!(c_1234, c_5678);

    // Synthetic interrupted orphan ToolResult always carries `duration_ms: None`.
    let mut header_orphan = open_header(&key, "turn-orphan");
    header_orphan.open_tool_call_ids.push("call-open".into());
    let actor = ActorAttribution::for_subject("subject:1");
    let orphans =
        build_interrupted_orphan_tool_results_with_items(&mut header_orphan, &[], 2, 110, &actor)
            .unwrap();
    assert_eq!(orphans.len(), 1);
    match &orphans[0].payload {
        TranscriptItemPayload::ToolResult(body) => assert_eq!(body.duration_ms, None),
        other => panic!("expected ToolResult, got {other:?}"),
    }
}

#[test]
fn masking_tombstone_and_raw_deleted_validation_clear_and_guard_duration_ms() {
    let key = ConversationKey::new("space:1", "sdk.direct", "conv-1").unwrap();
    let budget = desktop_budget();
    let mut header = open_header(&key, "turn-mask");
    let mut batch = admit_turn_items_batch(
        &mut header,
        &[tool_result_input(Some(1234))],
        1,
        &[],
        &[],
        &budget,
        105,
    )
    .unwrap();
    let base_item = batch.items.remove(0);

    for view in [
        TranscriptReplayView::HostUi,
        TranscriptReplayView::RawOwnerOnly,
        TranscriptReplayView::OperatorAudit,
        TranscriptReplayView::ModelContext,
    ] {
        let mut masked = base_item.clone();
        masked.lifecycle_state = TranscriptLifecycleState::Masked;
        masked.redaction_state = TranscriptRedactionState::Masked;
        masked.project_for_transcript_view(view, TranscriptRedactionState::RawAvailable);
        match &masked.payload {
            TranscriptItemPayload::ToolResult(body) => {
                assert_eq!(
                    body.duration_ms, None,
                    "masked view {view:?} leaked duration"
                );
            }
            other => panic!("expected ToolResult, got {other:?}"),
        }
    }

    let mut tombstoned = base_item.clone();
    tombstoned.redact_raw_tombstone();
    match &tombstoned.payload {
        TranscriptItemPayload::ToolResult(body) => assert_eq!(body.duration_ms, None),
        other => panic!("expected ToolResult, got {other:?}"),
    }
    tombstoned.validate_item().unwrap();

    // Tampering a RawDeleted tombstone to retain `duration_ms` must be rejected.
    if let TranscriptItemPayload::ToolResult(body) = &mut tombstoned.payload {
        body.duration_ms = Some(42);
    }
    let err = tombstoned.validate_item().unwrap_err();
    assert!(
        err.to_string()
            .contains("raw_deleted_item_retains_tool_duration"),
        "unexpected error: {err}"
    );
}
