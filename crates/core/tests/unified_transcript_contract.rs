use bm_core::budget::{
    compile_runtime_budget, RuntimeBudgetInput, RuntimeStoreMedium, StaticPlatformManifest,
    TranscriptGovernanceBudget,
};
use bm_core::feature_gate::{ProfileId, TargetFeature};
use bm_core::memory::authorization::LearningControls;
use bm_core::memory::{
    admit_text_body, admit_tool_payload, admit_turn_items_batch, settle_turn_header,
    strip_assistant_reasoning_tags, ActorAttribution, AssistantMessageSettlement,
    ConversationCompactionFold, ConversationKey, ConversationLifecycleState, ConversationMeta,
    IngressKind, MemoryTurnProtocol, MemoryTurnSource, MethodLearningMaterialSourceV1, PayloadRef,
    TextBodyRef, ToolResultOutcome, TranscriptBlobSlot, TranscriptItemInput, TranscriptItemPayload,
    TranscriptLifecycleState, TranscriptLifecycleTransition, TranscriptRedactionState,
    TranscriptTurnHeader, TurnPhase, TurnTerminalStatus, WorkMilestonePhase,
    MAX_TEXT_PREVIEW_BYTES,
};
use bm_core::orchestrator::PressureLevel;
use bm_core::resource::{
    RuntimeResourceProbeSource, RuntimeResourceSnapshot, RuntimeResourceUnavailableReason,
};

fn profile_budget(profile: ProfileId) -> TranscriptGovernanceBudget {
    let medium = if profile.target() == TargetFeature::Esp {
        RuntimeStoreMedium::EmbeddedFlash
    } else {
        RuntimeStoreMedium::VolatileMemory
    };
    let manifest = StaticPlatformManifest::for_profile(profile, medium);
    let mut snapshot = RuntimeResourceSnapshot::unavailable(
        100,
        RuntimeResourceProbeSource::StaticManifest,
        RuntimeResourceUnavailableReason::ProbeNotConfigured,
    );
    snapshot.unavailable_reason = None;
    snapshot.stale = false;
    snapshot.ttl_ms = 30_000;
    snapshot.available_parallelism = Some(16);
    snapshot.pressure = PressureLevel::Normal;
    snapshot.memory_total_bytes = Some(manifest.memory_floor_bytes.saturating_mul(4));
    snapshot.memory_available_bytes = Some(manifest.memory_floor_bytes.saturating_mul(3));
    snapshot.storage_total_bytes = Some(manifest.storage_floor_bytes.saturating_mul(4));
    snapshot.storage_available_bytes = Some(manifest.storage_floor_bytes.saturating_mul(3));
    if profile.target() == TargetFeature::Esp {
        snapshot.internal_heap_free_bytes = Some(180 * 1024);
        snapshot.internal_heap_minimum_free_bytes = Some(140 * 1024);
        snapshot.internal_heap_largest_block_bytes = Some(128 * 1024);
        snapshot.psram_total_bytes = Some(8 * 1024 * 1024);
        snapshot.psram_free_bytes = Some(6 * 1024 * 1024);
        snapshot.psram_largest_block_bytes = Some(4 * 1024 * 1024);
    }
    compile_runtime_budget(RuntimeBudgetInput {
        profile,
        resource_snapshot: snapshot,
        static_platform_manifest: manifest,
        provider_model_context_limit: None,
    })
    .transcript_governance_budget
}

fn sample_key() -> ConversationKey {
    ConversationKey::new("space-main", "native.host", "conv-alpha").unwrap()
}

fn sample_open_header(turn_id: &str, turn_seq: u64) -> TranscriptTurnHeader {
    TranscriptTurnHeader {
        key: sample_key(),
        mounted_subject_id: "subject-qingchuan".to_string(),
        turn_id: turn_id.to_string(),
        turn_seq,
        first_item_seq: 0,
        last_item_seq: 0,
        item_count: 0,
        turn_phase: TurnPhase::Open,
        lifecycle_state: TranscriptLifecycleState::Active,
        redaction_state: TranscriptRedactionState::RawAvailable,
        parent_turn_id: None,
        supersedes_turn_id: None,
        open_tool_call_ids: Vec::new(),
        open_seen_tool_call_ids: Vec::new(),
        open_tool_result_digests: Vec::new(),
        actor: ActorAttribution::for_subject("subject-qingchuan"),
        source: MemoryTurnSource {
            ingress: IngressKind::User,
            channel: "native.host".to_string(),
            provider: Some("native".to_string()),
            protocol: MemoryTurnProtocol::Native,
            endpoint: None,
            model_alias: None,
            model_resolved: None,
            request_id: None,
            client_conversation_hint: None,
        },
        source_scope: None,
        mounted_relationship_id: Some("rel-owner".to_string()),
        learning_ceiling: LearningControls::STANDARD,
        factual_admission_revision: 1,
        canonical_turn_digest: None,
        external_content_used: false,
        external_content_manifest: None,
        perception_source_uses: Vec::new(),
        execution_observation: None,
        host_refs: Vec::new(),
        learning_evidence: None,
        selection_receipt_id: None,
        created_at: 1_700_000_000,
        updated_at: 1_700_000_000,
        settled_at: None,
        settled_summary: None,
    }
}

#[test]
fn desktop_and_server_accept_256kib_messages_via_exclusive_blob_offload() {
    let desktop = profile_budget(ProfileId::DesktopMacosEmbeddedSdk);
    let server = profile_budget(ProfileId::ServerLinuxDevFull);
    let key = sample_key();

    // Multi-byte CJK payload hitting 256 KiB (well above the legacy 4 KiB ceiling).
    let unit = "中文字段验证";
    let mut long_text = String::with_capacity(256 * 1024);
    while long_text.len() + unit.len() <= 256 * 1024 {
        long_text.push_str(unit);
    }
    assert!(long_text.len() > 200 * 1024);

    let (body_a, blob_a) = admit_text_body(
        &long_text,
        &key,
        "subject-qingchuan",
        "turn-1",
        "item-1",
        &desktop,
    )
    .expect("256 KiB text must be accepted on DesktopMacosEmbeddedSdk");
    let (body_b, blob_b) = admit_text_body(
        &long_text,
        &key,
        "subject-qingchuan",
        "turn-1",
        "item-2",
        &server,
    )
    .expect("256 KiB text must be accepted on ServerLinuxDevFull");

    let (preview_a, key_a, len_a, sha_a) = match &body_a {
        TextBodyRef::BlobBacked {
            preview,
            blob_key,
            byte_len,
            sha256,
        } => (preview, blob_key, *byte_len, sha256),
        other => panic!("expected BlobBacked, got {other:?}"),
    };
    let (_, key_b, _, sha_b) = match &body_b {
        TextBodyRef::BlobBacked {
            preview,
            blob_key,
            byte_len,
            sha256,
        } => (preview, blob_key, *byte_len, sha256),
        other => panic!("expected BlobBacked, got {other:?}"),
    };

    assert!(preview_a.len() <= MAX_TEXT_PREVIEW_BYTES);
    assert!(long_text.starts_with(preview_a.as_str()));
    assert_eq!(len_a, long_text.len() as u64);
    assert_eq!(sha_a, sha_b);
    // Exclusive per-item blob key: identical text across items MUST NOT share keys.
    assert_ne!(key_a, key_b);
    assert_eq!(blob_a.unwrap().bytes, long_text.as_bytes());
    assert_eq!(blob_b.unwrap().bytes, long_text.as_bytes());

    // Reject only above profile transcript_message_max_bytes.
    let over_desktop = "a".repeat(desktop.transcript_message_max_bytes + 1);
    assert!(admit_text_body(
        &over_desktop,
        &key,
        "subject-qingchuan",
        "turn-1",
        "item-3",
        &desktop,
    )
    .is_err());
}

#[test]
fn single_turn_accepts_100_assistant_messages_across_batches() {
    let budget = profile_budget(ProfileId::DesktopMacosEmbeddedSdk);
    let mut header = sample_open_header("turn-loop", 1);
    let mut all_items = Vec::new();
    let mut next_seq = 1u64;

    let initial = admit_turn_items_batch(
        &mut header,
        &[TranscriptItemInput::UserMessage {
            text: "run full loop".to_string(),
            attachments: Vec::new(),
            steering: false,
            observed_at: 100,
            reply_to_item_id: None,
            actor: None,
            external_content: false,
        }],
        next_seq,
        &[],
        &[],
        &budget,
        100,
    )
    .unwrap();
    next_seq += initial.items.len() as u64;
    all_items.extend(initial.items);

    let mut emitted = 0usize;
    while emitted < 100 {
        let count = (100 - emitted).min(budget.max_items_per_append_batch);
        let batch: Vec<TranscriptItemInput> = (0..count)
            .map(|offset| TranscriptItemInput::AssistantMessage {
                text: format!("assistant step {}", emitted + offset + 1),
                attachments: Vec::new(),
                settlement: AssistantMessageSettlement::Complete,
                observed_at: 101 + (emitted + offset) as u64,
                reply_to_item_id: None,
                actor: None,
                external_content: false,
            })
            .collect();
        let admitted =
            admit_turn_items_batch(&mut header, &batch, next_seq, &[], &[], &budget, 200).unwrap();
        next_seq += admitted.items.len() as u64;
        all_items.extend(admitted.items);
        emitted += count;
    }

    assert_eq!(header.item_count, 101);
    assert_eq!(header.first_item_seq, 1);
    assert_eq!(header.last_item_seq, 101);
    for (idx, item) in all_items.iter().enumerate() {
        assert_eq!(item.item_seq, (idx + 1) as u64);
        assert_eq!(item.item_ordinal_in_turn, idx as u32);
    }

    let actor = header.actor.clone();
    let orphans = settle_turn_header(
        &mut header,
        &all_items,
        TurnTerminalStatus::Completed,
        300,
        &actor,
    )
    .unwrap();
    assert!(orphans.is_empty());
    assert!(header.permits_post_turn_learning());
}

#[test]
fn pure_tool_call_step_preserves_user_message_and_tracks_open_calls() {
    let budget = profile_budget(ProfileId::DesktopMacosEmbeddedSdk);
    let mut header = sample_open_header("turn-tool", 1);

    let step1 = admit_turn_items_batch(
        &mut header,
        &[
            TranscriptItemInput::UserMessage {
                text: "check workspace files".to_string(),
                attachments: Vec::new(),
                steering: false,
                observed_at: 10,
                reply_to_item_id: None,
                actor: None,
                external_content: false,
            },
            TranscriptItemInput::ToolCall {
                call_id: "call-1".to_string(),
                tool_name: "list_dir".to_string(),
                arguments_json: r#"{"path":"."}"#.to_string(),
                risk_level: Some("low".to_string()),
                observed_at: 11,
                reply_to_item_id: None,
                actor: None,
            },
        ],
        1,
        &[],
        &[],
        &budget,
        11,
    )
    .unwrap();
    assert_eq!(header.open_tool_call_ids, vec!["call-1".to_string()]);
    assert_eq!(step1.items.len(), 2);

    let step2 = admit_turn_items_batch(
        &mut header,
        &[
            TranscriptItemInput::ToolResult {
                call_id: "call-1".to_string(),
                tool_name: "list_dir".to_string(),
                outcome: ToolResultOutcome::Succeeded,
                summary: "listed 3 entries".to_string(),
                output: "Cargo.toml\ncrates\ndocs".to_string(),
                exit_code: Some(0),
                duration_ms: None,
                external_content: false,
                external_spill_hint: None,
                observed_at: 12,
                reply_to_item_id: None,
                actor: None,
            },
            TranscriptItemInput::AssistantMessage {
                text: "Found Cargo.toml, crates, and docs.".to_string(),
                attachments: Vec::new(),
                settlement: AssistantMessageSettlement::Complete,
                observed_at: 13,
                reply_to_item_id: None,
                actor: None,
                external_content: false,
            },
        ],
        3,
        &["call-1".to_string()],
        &[],
        &budget,
        13,
    )
    .unwrap();
    assert!(header.open_tool_call_ids.is_empty());

    let mut all_items = step1.items;
    all_items.extend(step2.items);
    let actor = header.actor.clone();
    let orphans = settle_turn_header(
        &mut header,
        &all_items,
        TurnTerminalStatus::Completed,
        14,
        &actor,
    )
    .unwrap();
    assert!(orphans.is_empty());
    assert!(matches!(
        all_items[0].payload,
        TranscriptItemPayload::UserMessage(_)
    ));
}

#[test]
fn oversized_tool_payload_never_rejects_and_degrades_by_profile() {
    let key = sample_key();
    let desktop = profile_budget(ProfileId::DesktopMacosEmbeddedSdk);
    let esp = profile_budget(ProfileId::EspEmbeddedSdk);

    // Larger than desktop tool_payload_blob_max_bytes (256 KiB) with CJK characters.
    let huge = format!(
        "HEAD_MARKER_{}_TAIL_MARKER",
        "日志行".repeat(desktop.tool_payload_blob_max_bytes / 3)
    );
    assert!(huge.len() > desktop.tool_payload_blob_max_bytes);

    let (desktop_ref, desktop_blob) = admit_tool_payload(
        &huge,
        &key,
        "subject-qingchuan",
        "turn-1",
        "item-1",
        TranscriptBlobSlot::ToolOutput,
        &desktop,
        None,
    );
    match desktop_ref {
        PayloadRef::BlobBacked {
            head_tail_preview,
            byte_len,
            truncated,
            ..
        } => {
            assert!(truncated);
            assert!(byte_len <= desktop.tool_payload_blob_max_bytes as u64);
            assert!(head_tail_preview.contains("HEAD_MARKER_"));
            assert!(head_tail_preview.contains("_TAIL_MARKER"));
        }
        other => panic!("expected truncated BlobBacked, got {other:?}"),
    }
    let blob = desktop_blob.unwrap();
    assert!(blob.bytes.len() <= desktop.tool_payload_blob_max_bytes);
    let stored_str = std::str::from_utf8(&blob.bytes).unwrap();
    assert!(stored_str.contains("HEAD_MARKER_"));
    assert!(stored_str.contains("_TAIL_MARKER"));

    // ESP has tool_payload_blob_max_bytes == 0 -> degrades cleanly to SummaryOnly.
    let (esp_ref, esp_blob) = admit_tool_payload(
        &huge,
        &key,
        "subject-qingchuan",
        "turn-1",
        "item-1",
        TranscriptBlobSlot::ToolOutput,
        &esp,
        Some("/tmp/spill.log".to_string()),
    );
    assert!(esp_blob.is_none());
    match esp_ref {
        PayloadRef::SummaryOnly {
            summary,
            original_byte_len,
            external_spill_hint,
        } => {
            assert!(summary.len() <= esp.tool_payload_inline_max_bytes);
            assert_eq!(original_byte_len, huge.len() as u64);
            assert_eq!(external_spill_hint.as_deref(), Some("/tmp/spill.log"));
        }
        other => panic!("expected SummaryOnly on ESP, got {other:?}"),
    }
}

#[test]
fn tool_result_dedup_allows_idempotent_replay_and_rejects_tampering() {
    let budget = profile_budget(ProfileId::DesktopMacosEmbeddedSdk);
    let mut header = sample_open_header("turn-dedup", 1);

    let first = admit_turn_items_batch(
        &mut header,
        &[TranscriptItemInput::ToolResult {
            call_id: "call-42".to_string(),
            tool_name: "fetch".to_string(),
            outcome: ToolResultOutcome::Succeeded,
            summary: "ok".to_string(),
            output: "payload-exact".to_string(),
            exit_code: Some(0),
            duration_ms: None,
            external_content: false,
            external_spill_hint: None,
            observed_at: 10,
            reply_to_item_id: None,
            actor: None,
        }],
        1,
        &["call-42".to_string()],
        &[],
        &budget,
        10,
    )
    .unwrap();
    assert_eq!(first.items.len(), 1);
    let recorded_sha = match &first.items[0].payload {
        TranscriptItemPayload::ToolResult(body) => body.content_sha256.clone(),
        _ => unreachable!(),
    };
    let existing_results = vec![("call-42".to_string(), recorded_sha)];

    // Identical replay -> skipped idempotently.
    let replay = admit_turn_items_batch(
        &mut header,
        &[TranscriptItemInput::ToolResult {
            call_id: "call-42".to_string(),
            tool_name: "fetch".to_string(),
            outcome: ToolResultOutcome::Succeeded,
            summary: "ok".to_string(),
            output: "payload-exact".to_string(),
            exit_code: Some(0),
            duration_ms: None,
            external_content: false,
            external_spill_hint: None,
            observed_at: 11,
            reply_to_item_id: None,
            actor: None,
        }],
        2,
        &["call-42".to_string()],
        &existing_results,
        &budget,
        11,
    )
    .unwrap();
    assert!(replay.items.is_empty());
    assert_eq!(replay.skipped_duplicate_tool_results, 1);

    // Tampered payload for same call_id -> fail closed.
    let tampered = admit_turn_items_batch(
        &mut header,
        &[TranscriptItemInput::ToolResult {
            call_id: "call-42".to_string(),
            tool_name: "fetch".to_string(),
            outcome: ToolResultOutcome::Succeeded,
            summary: "ok".to_string(),
            output: "payload-TAMPERED".to_string(),
            exit_code: Some(0),
            duration_ms: None,
            external_content: false,
            external_spill_hint: None,
            observed_at: 12,
            reply_to_item_id: None,
            actor: None,
        }],
        2,
        &["call-42".to_string()],
        &existing_results,
        &budget,
        12,
    );
    assert!(tampered.is_err());
}

#[test]
fn orphan_tool_calls_settle_with_synthetic_interrupted_results() {
    let budget = profile_budget(ProfileId::DesktopMacosEmbeddedSdk);
    let mut header = sample_open_header("turn-crash", 1);

    let step = admit_turn_items_batch(
        &mut header,
        &[
            TranscriptItemInput::UserMessage {
                text: "deploy service".to_string(),
                attachments: Vec::new(),
                steering: false,
                observed_at: 10,
                reply_to_item_id: None,
                actor: None,
                external_content: false,
            },
            TranscriptItemInput::ToolCall {
                call_id: "call-a".to_string(),
                tool_name: "shell".to_string(),
                arguments_json: "{}".to_string(),
                risk_level: None,
                observed_at: 11,
                reply_to_item_id: None,
                actor: None,
            },
            TranscriptItemInput::ToolCall {
                call_id: "call-b".to_string(),
                tool_name: "http".to_string(),
                arguments_json: "{}".to_string(),
                risk_level: None,
                observed_at: 12,
                reply_to_item_id: None,
                actor: None,
            },
        ],
        1,
        &[],
        &[],
        &budget,
        12,
    )
    .unwrap();
    assert_eq!(header.open_tool_call_ids.len(), 2);

    let actor = header.actor.clone();
    let orphans = settle_turn_header(
        &mut header,
        &step.items,
        TurnTerminalStatus::InterruptedByCrash,
        20,
        &actor,
    )
    .unwrap();

    assert_eq!(orphans.len(), 2);
    assert!(header.open_tool_call_ids.is_empty());
    assert_eq!(
        header.turn_phase,
        TurnPhase::Settled(TurnTerminalStatus::InterruptedByCrash)
    );
    assert!(header.canonical_turn_digest.is_some());
    assert!(!header.permits_post_turn_learning());
    for orphan in &orphans {
        assert!(orphan.synthetic);
        assert!(!orphan.permits_post_turn_learning());
        match &orphan.payload {
            TranscriptItemPayload::ToolResult(body) => {
                assert_eq!(body.outcome, ToolResultOutcome::InterruptedOrOrphaned);
            }
            other => panic!("expected ToolResult, got {other:?}"),
        }
    }
}

#[test]
fn assistant_reasoning_tags_stripped_without_affecting_user_messages() {
    let model_raw =
        "<think>internal chain of thought</think>\nFinal answer.<THINKING>more</THINKING>";
    assert_eq!(strip_assistant_reasoning_tags(model_raw), "Final answer.");

    let unclosed = "Visible part.<think>unclosed reasoning tail";
    assert_eq!(strip_assistant_reasoning_tags(unclosed), "Visible part.");

    // User messages mentioning <think> literally must remain intact via admit_text_body.
    let budget = profile_budget(ProfileId::DesktopMacosEmbeddedSdk);
    let user_literal = "Please explain what <think> tags mean in XML.";
    let (body, blob) = admit_text_body(
        user_literal,
        &sample_key(),
        "subject-qingchuan",
        "turn-1",
        "item-1",
        &budget,
    )
    .unwrap();
    assert!(blob.is_none());
    assert_eq!(body.inline_str(), Some(user_literal));
}

#[test]
fn post_turn_learning_hard_gate_and_external_taint_propagation() {
    let budget = profile_budget(ProfileId::DesktopMacosEmbeddedSdk);
    let mut header = sample_open_header("turn-gate", 1);
    assert!(!header.permits_post_turn_learning());

    let admitted = admit_turn_items_batch(
        &mut header,
        &[
            TranscriptItemInput::UserMessage {
                text: "read web page".to_string(),
                attachments: Vec::new(),
                steering: false,
                observed_at: 10,
                reply_to_item_id: None,
                actor: None,
                external_content: false,
            },
            TranscriptItemInput::ToolResult {
                call_id: "call-web".to_string(),
                tool_name: "web_fetch".to_string(),
                outcome: ToolResultOutcome::Succeeded,
                summary: "fetched html".to_string(),
                output: "<html>untrusted</html>".to_string(),
                exit_code: Some(0),
                duration_ms: None,
                external_content: true,
                external_spill_hint: None,
                observed_at: 11,
                reply_to_item_id: None,
                actor: None,
            },
            TranscriptItemInput::WorkMilestone {
                run_id: "run-1".to_string(),
                phase: WorkMilestonePhase::Completed,
                title: "fetch done".to_string(),
                summary: "saved".to_string(),
                artifact_ids: vec![],
                observed_at: 12,
                reply_to_item_id: None,
                actor: None,
            },
        ],
        1,
        &["call-web".to_string()],
        &[],
        &budget,
        12,
    )
    .unwrap();
    // External tool result immediately taints header.external_content_used.
    assert!(header.external_content_used);
    assert!(!admitted.items[1].permits_post_turn_learning());

    // Only Settled(Completed) + Active|Archived + RawAvailable permits post-turn learning.
    for status in [
        TurnTerminalStatus::UserOnly,
        TurnTerminalStatus::Cancelled,
        TurnTerminalStatus::UpstreamFailed,
        TurnTerminalStatus::IncompleteStream,
        TurnTerminalStatus::InterruptedByCrash,
        TurnTerminalStatus::RejectedByPolicy,
    ] {
        let mut h = sample_open_header("turn-non-completed", 1);
        let actor = h.actor.clone();
        settle_turn_header(&mut h, &[], status, 50, &actor).unwrap();
        assert!(!h.permits_post_turn_learning(), "{status:?} must not learn");
    }

    let mut completed = sample_open_header("turn-ok", 2);
    let completed_items = admit_turn_items_batch(
        &mut completed,
        &[
            TranscriptItemInput::UserMessage {
                text: "hello".into(),
                attachments: Vec::new(),
                steering: false,
                observed_at: 40,
                reply_to_item_id: None,
                actor: None,
                external_content: false,
            },
            TranscriptItemInput::AssistantMessage {
                text: "world".into(),
                attachments: Vec::new(),
                settlement: AssistantMessageSettlement::Complete,
                observed_at: 45,
                reply_to_item_id: None,
                actor: None,
                external_content: false,
            },
        ],
        1,
        &[],
        &[],
        &budget,
        45,
    )
    .unwrap();
    let actor = completed.actor.clone();
    settle_turn_header(
        &mut completed,
        &completed_items.items,
        TurnTerminalStatus::Completed,
        50,
        &actor,
    )
    .unwrap();
    assert!(completed.permits_post_turn_learning());

    completed.lifecycle_state = TranscriptLifecycleState::Archived;
    assert!(completed.permits_post_turn_learning());

    completed.lifecycle_state = TranscriptLifecycleState::Superseded;
    assert!(!completed.permits_post_turn_learning());

    completed.lifecycle_state = TranscriptLifecycleState::Masked;
    completed.redaction_state = TranscriptRedactionState::Masked;
    assert!(!completed.permits_post_turn_learning());

    completed.lifecycle_state = TranscriptLifecycleState::RawDeleted;
    completed.redaction_state = TranscriptRedactionState::RawDeleted;
    assert!(!completed.permits_post_turn_learning());
}

#[test]
fn delete_raw_tombstone_returns_exclusive_blobs_and_superseded_never_resurrects() {
    let budget = profile_budget(ProfileId::DesktopMacosEmbeddedSdk);
    let mut header = sample_open_header("turn-del", 1);
    let big = "x".repeat(budget.transcript_inline_text_max_bytes + 1024);

    let admitted = admit_turn_items_batch(
        &mut header,
        &[TranscriptItemInput::UserMessage {
            text: big,
            attachments: Vec::new(),
            steering: false,
            observed_at: 10,
            reply_to_item_id: Some("item_prev".to_string()),
            actor: None,
            external_content: false,
        }],
        1,
        &[],
        &[],
        &budget,
        10,
    )
    .unwrap();
    let expected_blob_key = admitted.blobs[0].blob_key.clone();
    let mut item = admitted.items.into_iter().next().unwrap();

    let removed_blobs = item.redact_raw_tombstone();
    assert_eq!(removed_blobs, vec![expected_blob_key]);
    assert_eq!(item.lifecycle_state, TranscriptLifecycleState::RawDeleted);
    assert_eq!(item.redaction_state, TranscriptRedactionState::RawDeleted);
    assert_eq!(item.item_seq, 1);
    assert_eq!(item.reply_to_item_id.as_deref(), Some("item_prev"));
    assert!(item.owned_blob_keys().is_empty());

    // Superseded never resurrects under Restore or Archive.
    let after_restore = TranscriptLifecycleTransition::Restore.states_after(
        TranscriptLifecycleState::Superseded,
        TranscriptRedactionState::RawAvailable,
    );
    assert_eq!(
        after_restore,
        (
            TranscriptLifecycleState::Superseded,
            TranscriptRedactionState::RawAvailable
        )
    );
    let after_delete = TranscriptLifecycleTransition::DeleteRaw.states_after(
        TranscriptLifecycleState::Superseded,
        TranscriptRedactionState::RawAvailable,
    );
    assert_eq!(
        after_delete,
        (
            TranscriptLifecycleState::RawDeleted,
            TranscriptRedactionState::RawDeleted
        )
    );
}

#[test]
fn compaction_v32_rejects_open_turns_and_skips_superseded_and_synthetic_items() {
    let budget = profile_budget(ProfileId::DesktopMacosEmbeddedSdk);
    let open_header = sample_open_header("turn-open", 1);
    let mut fold = ConversationCompactionFold::new(None);
    assert!(fold
        .observe_turn_header_and_items(&open_header, &[], false, &mut None)
        .is_err());

    // Turn 1: Superseded (should advance turn/item seq without contributing text).
    let mut t1 = sample_open_header("turn-1", 1);
    let t1_items = admit_turn_items_batch(
        &mut t1,
        &[TranscriptItemInput::UserMessage {
            text: "superseded secret draft".to_string(),
            attachments: Vec::new(),
            steering: false,
            observed_at: 10,
            reply_to_item_id: None,
            actor: None,
            external_content: false,
        }],
        1,
        &[],
        &[],
        &budget,
        10,
    )
    .unwrap()
    .items;
    let actor = t1.actor.clone();
    settle_turn_header(
        &mut t1,
        &t1_items,
        TurnTerminalStatus::Completed,
        11,
        &actor,
    )
    .unwrap();
    t1.lifecycle_state = TranscriptLifecycleState::Superseded;

    // Turn 2: Active completed turn with a real message and a synthetic interrupted tool result.
    let mut t2 = sample_open_header("turn-2", 2);
    let mut t2_items = admit_turn_items_batch(
        &mut t2,
        &[
            TranscriptItemInput::UserMessage {
                text: "confirmed production fact".to_string(),
                attachments: Vec::new(),
                steering: false,
                observed_at: 20,
                reply_to_item_id: None,
                actor: None,
                external_content: false,
            },
            TranscriptItemInput::ToolCall {
                call_id: "call-orphan".to_string(),
                tool_name: "noop".to_string(),
                arguments_json: "{}".to_string(),
                risk_level: None,
                observed_at: 21,
                reply_to_item_id: None,
                actor: None,
            },
        ],
        2,
        &[],
        &[],
        &budget,
        21,
    )
    .unwrap()
    .items;
    let orphans = settle_turn_header(
        &mut t2,
        &t2_items,
        TurnTerminalStatus::Completed,
        22,
        &actor,
    )
    .unwrap();
    t2_items.extend(orphans);

    fold.observe_turn_header_and_items(&t1, &t1_items, false, &mut None)
        .unwrap();
    fold.observe_turn_header_and_items(&t2, &t2_items, false, &mut None)
        .unwrap();
    let checkpoint = fold
        .finish(
            sample_key(),
            "subject-qingchuan".to_string(),
            Some("rel-owner".to_string()),
            2,
            30,
        )
        .unwrap();
    assert_eq!(checkpoint.through_sequence, 2);
    assert_eq!(checkpoint.through_item_seq, t2.last_item_seq);
    assert!(checkpoint.summary.contains("confirmed production fact"));
    assert!(!checkpoint.summary.contains("superseded secret draft"));
    assert!(!checkpoint
        .summary
        .contains("interrupted_before_tool_result"));
}

#[test]
fn esp_stack_frame_size_guard_and_conversation_meta_validation() {
    assert!(
        std::mem::size_of::<TranscriptItemPayload>() <= 32,
        "TranscriptItemPayload must stay boxed and compact for Xtensa stack frames, got {}",
        std::mem::size_of::<TranscriptItemPayload>()
    );
    assert!(
        std::mem::size_of::<TextBodyRef>() <= 96,
        "TextBodyRef size unexpectedly large: {}",
        std::mem::size_of::<TextBodyRef>()
    );

    let meta = ConversationMeta {
        source_scope: None,
        key: sample_key(),
        mounted_subject_id: "subject-qingchuan".to_string(),
        title: Some("Sprint Planning".to_string()),
        external_thread_id: Some("thread-001".to_string()),
        lifecycle: ConversationLifecycleState::Active,
        active_turn_id: None,
        last_execution_observation_turn_id: None,
        last_turn_seq: 0,
        last_settled_turn_seq: 0,
        last_item_seq: 0,
        revision: 1,
        created_at: 100,
        updated_at: 100,
    };
    meta.validate().unwrap();
}

#[test]
fn pfi2_transcript_item_source_contract() {
    let valid = MethodLearningMaterialSourceV1::TranscriptItem {
        item_seq: 1,
        item_id: "item-1".to_string(),
    };
    assert!(valid.validate_contract());

    let zero_seq = MethodLearningMaterialSourceV1::TranscriptItem {
        item_seq: 0,
        item_id: "item-1".to_string(),
    };
    assert!(!zero_seq.validate_contract());

    let empty_id = MethodLearningMaterialSourceV1::TranscriptItem {
        item_seq: 1,
        item_id: String::new(),
    };
    assert!(!empty_id.validate_contract());
}

#[test]
fn retired_transcript_blob_attachment_and_slot_are_rejected() {
    use bm_core::memory::{
        TranscriptAttachmentKind, TranscriptAttachmentRef, TranscriptAttachmentStorage,
        TranscriptBlobSlot,
    };

    assert!(
        serde_json::from_value::<TranscriptAttachmentStorage>(serde_json::json!({
            "kind": "transcript_blob",
            "blob_key": "subject__s__ms__m__ch__c__cv__v__turn__t__item__i__slot__attachment__att__a1",
        }))
        .is_err(),
        "retired transcript_blob attachment storage must be rejected"
    );
    assert!(
        serde_json::from_value::<TranscriptBlobSlot>(serde_json::json!("attachment")).is_err(),
        "retired attachment blob slot must be rejected"
    );

    let budget = profile_budget(ProfileId::DesktopMacosEmbeddedSdk);
    let mut header = sample_open_header("turn-att-ext", 1);
    let valid_sha = "a".repeat(64);
    let legit = TranscriptItemInput::UserMessage {
        text: "two external attachments".into(),
        attachments: vec![
            TranscriptAttachmentRef {
                attachment_id: "att-1".into(),
                kind: TranscriptAttachmentKind::Video,
                mime_type: "video/mp4".into(),
                filename: Some("clip.mp4".into()),
                byte_len: 1024,
                sha256: valid_sha.clone(),
                caption_or_transcript_hint: Some("short clip".into()),
                storage: TranscriptAttachmentStorage::ExternalHostOpaque {
                    ref_id: "host-vid-1".into(),
                },
            },
            TranscriptAttachmentRef {
                attachment_id: "att-2".into(),
                kind: TranscriptAttachmentKind::Document,
                mime_type: "application/pdf".into(),
                filename: None,
                byte_len: 2048,
                sha256: valid_sha,
                caption_or_transcript_hint: None,
                storage: TranscriptAttachmentStorage::ExternalHostOpaque {
                    ref_id: "host-doc-2".into(),
                },
            },
        ],
        steering: false,
        observed_at: 100,
        reply_to_item_id: None,
        actor: None,
        external_content: false,
    };
    let admitted = admit_turn_items_batch(&mut header, &[legit], 1, &[], &[], &budget, 100)
        .expect("external multi-attachment item should succeed");
    admitted.items[0].validate_item().unwrap();
    assert!(admitted.items[0].owned_blob_keys().is_empty());
}

#[test]
fn reasoning_stripper_preserves_code_spans_handles_nesting_and_runs_at_admission_boundary() {
    let fenced = "Here is an example:\n```xml\n<think>keep inside fence</think>\n```\nAnd inline `<thinking>keep</thinking>`.";
    assert_eq!(strip_assistant_reasoning_tags(fenced), fenced);

    let indented = "  keep leading indent  ";
    assert_eq!(strip_assistant_reasoning_tags(indented), indented);

    let nested = "<think>outer <think>inner</think> still hidden</think>Final answer";
    assert_eq!(strip_assistant_reasoning_tags(nested), "Final answer");

    let budget = profile_budget(ProfileId::DesktopMacosEmbeddedSdk);
    let mut header = sample_open_header("turn-cot-admit", 1);
    let admitted = admit_turn_items_batch(
        &mut header,
        &[
            TranscriptItemInput::UserMessage {
                text: "Explain <think> tags please".into(),
                attachments: Vec::new(),
                steering: false,
                observed_at: 100,
                reply_to_item_id: None,
                actor: None,
                external_content: false,
            },
            TranscriptItemInput::AssistantMessage {
                text: "<think>secret chain of thought</think>Visible answer".into(),
                attachments: Vec::new(),
                settlement: AssistantMessageSettlement::Complete,
                observed_at: 101,
                reply_to_item_id: None,
                actor: None,
                external_content: false,
            },
        ],
        1,
        &[],
        &[],
        &budget,
        101,
    )
    .unwrap();
    assert_eq!(
        admitted.items[0].payload,
        TranscriptItemPayload::UserMessage(Box::new(bm_core::memory::UserItemBody {
            text: TextBodyRef::inline("Explain <think> tags please"),
            attachments: Vec::new(),
            steering: false,
            original_role: None,
        }))
    );
    assert_eq!(
        admitted.items[1].payload,
        TranscriptItemPayload::AssistantMessage(Box::new(bm_core::memory::AssistantItemBody {
            text: TextBodyRef::inline("Visible answer"),
            attachments: Vec::new(),
            settlement: AssistantMessageSettlement::Complete,
        }))
    );
}

#[test]
fn compaction_blocks_restricted_authorities_and_orphan_results_resolve_tool_name() {
    use bm_core::memory::{ConversationCompactionFold, MemoryEvidenceAuthority};

    let budget = profile_budget(ProfileId::DesktopMacosEmbeddedSdk);
    let mut header = sample_open_header("turn-priv-compact", 1);
    let admitted = admit_turn_items_batch(
        &mut header,
        &[
            TranscriptItemInput::UserMessage {
                text: "Public user hello".into(),
                attachments: Vec::new(),
                steering: false,
                observed_at: 100,
                reply_to_item_id: None,
                actor: None,
                external_content: false,
            },
            TranscriptItemInput::ToolCall {
                call_id: "call-42".into(),
                tool_name: "read_disk".into(),
                arguments_json: "{}".into(),
                risk_level: None,
                observed_at: 101,
                reply_to_item_id: None,
                actor: None,
            },
        ],
        1,
        &[],
        &[],
        &budget,
        101,
    )
    .unwrap();
    let mut items = admitted.items;
    items[0].authority = MemoryEvidenceAuthority::PrivateGardenInternal;
    let actor = header.actor.clone();
    let orphans = settle_turn_header(
        &mut header,
        &items,
        TurnTerminalStatus::InterruptedByCrash,
        102,
        &actor,
    )
    .unwrap();
    assert_eq!(orphans.len(), 1);
    match &orphans[0].payload {
        TranscriptItemPayload::ToolResult(body) => {
            assert_eq!(body.tool_name, "read_disk");
        }
        other => panic!("expected orphan tool result, got {other:?}"),
    }
    items.extend(orphans);
    for item in &items {
        item.validate_item().unwrap();
    }

    let mut fold = ConversationCompactionFold::new(None);
    fold.observe_turn_header_and_items(&header, &items, false, &mut None)
        .unwrap();
    let checkpoint = fold
        .finish(
            header.key.clone(),
            header.mounted_subject_id.clone(),
            header.mounted_relationship_id.clone(),
            1,
            102,
        )
        .unwrap();
    assert!(
        !checkpoint.summary.contains("Public user hello"),
        "PrivateGardenInternal item must never enter compaction summary"
    );
}

#[test]
fn assistant_message_attachments_validate_hash_own_blobs_and_redact() {
    use bm_core::memory::{
        compute_canonical_turn_digest_v3, TranscriptAttachmentKind, TranscriptAttachmentRef,
        TranscriptAttachmentStorage, TranscriptBlobSlot,
    };

    let budget = profile_budget(ProfileId::DesktopMacosEmbeddedSdk);
    let mut header = sample_open_header("turn-asst-att", 1);
    let sha_a = "a".repeat(64);
    let sha_b = "b".repeat(64);
    let att_vid = TranscriptAttachmentRef {
        attachment_id: "vid-1".to_string(),
        kind: TranscriptAttachmentKind::Video,
        mime_type: "video/mp4".to_string(),
        filename: Some("demo.mp4".to_string()),
        byte_len: 1024,
        sha256: sha_a,
        caption_or_transcript_hint: Some("quarterly demo".to_string()),
        storage: TranscriptAttachmentStorage::ExternalHostOpaque {
            ref_id: "host-vid-1".to_string(),
        },
    };
    let att_ext = TranscriptAttachmentRef {
        attachment_id: "doc-1".to_string(),
        kind: TranscriptAttachmentKind::Document,
        mime_type: "application/pdf".to_string(),
        filename: Some("report.pdf".to_string()),
        byte_len: 4096,
        sha256: sha_b,
        caption_or_transcript_hint: None,
        storage: TranscriptAttachmentStorage::ExternalHostOpaque {
            ref_id: "host-art-7".to_string(),
        },
    };

    // Duplicate attachment_id in AssistantMessage must fail admission.
    let dup_err = admit_turn_items_batch(
        &mut sample_open_header("turn-asst-att", 1),
        &[TranscriptItemInput::AssistantMessage {
            text: "dup".into(),
            attachments: vec![att_ext.clone(), att_ext.clone()],
            settlement: AssistantMessageSettlement::Complete,
            observed_at: 200,
            reply_to_item_id: None,
            actor: None,
            external_content: false,
        }],
        1,
        &[],
        &[],
        &budget,
        200,
    )
    .expect_err("duplicate assistant attachment id must fail");
    assert!(dup_err
        .to_string()
        .contains("duplicate_attachment_id_in_item"));

    let long_text = "A".repeat(budget.transcript_inline_text_max_bytes + 64);
    let admitted = admit_turn_items_batch(
        &mut header,
        &[TranscriptItemInput::AssistantMessage {
            text: long_text.clone(),
            attachments: vec![att_vid, att_ext],
            settlement: AssistantMessageSettlement::Complete,
            observed_at: 200,
            reply_to_item_id: None,
            actor: None,
            external_content: false,
        }],
        1,
        &[],
        &[],
        &budget,
        200,
    )
    .unwrap();
    let mut item = admitted.items[0].clone();
    item.validate_item().unwrap();
    let text_blob_key = admitted.blobs[0].blob_key.clone();
    assert_eq!(
        item.blob_metadata_for_key(&text_blob_key),
        Some((
            TranscriptBlobSlot::TextBody,
            long_text.len() as u64,
            admitted.blobs[0].sha256.as_str(),
        ))
    );
    assert_eq!(item.owned_blob_keys(), vec![text_blob_key.clone()]);

    let digest_with_att =
        compute_canonical_turn_digest_v3(&header, std::slice::from_ref(&item)).unwrap();
    let mut item_no_att = item.clone();
    if let TranscriptItemPayload::AssistantMessage(body) = &mut item_no_att.payload {
        body.attachments.clear();
    }
    let digest_without_att =
        compute_canonical_turn_digest_v3(&header, std::slice::from_ref(&item_no_att)).unwrap();
    assert_ne!(digest_with_att, digest_without_att);

    let erased = item.redact_raw_tombstone();
    assert_eq!(erased, vec![text_blob_key]);
    if let TranscriptItemPayload::AssistantMessage(body) = &item.payload {
        assert!(body.attachments.is_empty());
    } else {
        panic!("expected AssistantMessage");
    }
}

#[test]
fn canonical_commitment_matches_bit_for_bit_between_header_and_projected_record() {
    use bm_core::memory::{
        post_turn_governance_transcript_digest, post_turn_governance_turn_header_digest,
        procedural_transcript_state_digest, procedural_turn_header_state_digest,
        project_settled_turn_record, CanonicalTurnCommitmentV1, SubjectSoulSourceRefV1,
        TranscriptItemRecord, TranscriptLifecycleTransition,
    };

    let budget = profile_budget(ProfileId::DesktopMacosEmbeddedSdk);
    let mut header = sample_open_header("turn-commit-eq", 1);
    let admitted = admit_turn_items_batch(
        &mut header,
        &[
            TranscriptItemInput::UserMessage {
                text: "Remember I prefer dark roast coffee".into(),
                attachments: Vec::new(),
                steering: false,
                observed_at: 1_700_000_010,
                reply_to_item_id: None,
                actor: None,
                external_content: false,
            },
            TranscriptItemInput::AssistantMessage {
                text: "Noted, dark roast coffee it is.".into(),
                attachments: Vec::new(),
                settlement: AssistantMessageSettlement::Complete,
                observed_at: 1_700_000_015,
                reply_to_item_id: None,
                actor: None,
                external_content: false,
            },
        ],
        1,
        &[],
        &[],
        &budget,
        1_700_000_015,
    )
    .unwrap();
    let actor = header.actor.clone();
    settle_turn_header(
        &mut header,
        &admitted.items,
        TurnTerminalStatus::Completed,
        1_700_000_020,
        &actor,
    )
    .unwrap();
    let items = admitted.items;

    let assert_all_match = |h: &TranscriptTurnHeader, it: &[TranscriptItemRecord]| {
        let rec = project_settled_turn_record(h, it, |_| Ok(None)).unwrap();
        let ch = CanonicalTurnCommitmentV1::from_turn_header(h).unwrap();
        let cr = CanonicalTurnCommitmentV1::from_turn_record(&rec).unwrap();
        assert_eq!(ch, cr);
        assert_eq!(
            post_turn_governance_turn_header_digest(h).unwrap(),
            post_turn_governance_transcript_digest(&rec).unwrap()
        );
        assert_eq!(
            procedural_turn_header_state_digest(h).unwrap(),
            procedural_transcript_state_digest(&rec).unwrap()
        );
        assert_eq!(
            ch.perception_dependent_digest(h.lifecycle_state).unwrap(),
            cr.perception_dependent_digest(rec.lifecycle_state).unwrap()
        );
        if h.permits_post_turn_learning() {
            assert_eq!(
                SubjectSoulSourceRefV1::from_turn_header(h).unwrap(),
                SubjectSoulSourceRefV1::from_transcript(&rec).unwrap()
            );
        }
    };

    assert_all_match(&header, &items);

    let orig_gov = post_turn_governance_turn_header_digest(&header).unwrap();
    let orig_soul = SubjectSoulSourceRefV1::from_turn_header(&header).unwrap();

    // Archive and Restore preserve governance & soul digests.
    let mut archived = header.clone();
    archived.apply_lifecycle_transition(TranscriptLifecycleTransition::Archive, 1_700_000_030);
    assert_eq!(
        post_turn_governance_turn_header_digest(&archived).unwrap(),
        orig_gov
    );
    assert!(orig_soul.matches_turn_header(&archived));
    assert_all_match(&archived, &items);

    archived.apply_lifecycle_transition(TranscriptLifecycleTransition::Restore, 1_700_000_040);
    assert_eq!(
        post_turn_governance_turn_header_digest(&archived).unwrap(),
        orig_gov
    );
    assert!(orig_soul.matches_turn_header(&archived));
    assert_all_match(&archived, &items);

    // Superseded, Masked, Single-Item DeleteRaw, and Full DeleteRaw all stay bit-for-bit matched.
    let mut superseded = header.clone();
    superseded.lifecycle_state = TranscriptLifecycleState::Superseded;
    superseded.updated_at = 1_700_000_050;
    if let Some(summary) = superseded.settled_summary.as_mut() {
        summary.refresh_host_ui_stats(superseded.lifecycle_state, superseded.redaction_state);
    }
    assert_all_match(&superseded, &items);

    let mut masked = header.clone();
    masked.apply_lifecycle_transition(TranscriptLifecycleTransition::Mask, 1_700_000_060);
    assert_ne!(
        post_turn_governance_turn_header_digest(&masked).unwrap(),
        orig_gov
    );
    assert_all_match(&masked, &items);

    let mut single_deleted = header.clone();
    let mut single_items = items.clone();
    single_items[1].redact_raw_tombstone();
    assert!(single_deleted.mark_single_item_raw_deleted(&single_items[1].item_id, 1_700_000_065));
    assert_ne!(
        post_turn_governance_turn_header_digest(&single_deleted).unwrap(),
        orig_gov
    );
    assert_all_match(&single_deleted, &single_items);

    let mut deleted = header.clone();
    let mut deleted_items = items.clone();
    for item in &mut deleted_items {
        item.redact_raw_tombstone();
    }
    deleted.apply_lifecycle_transition(TranscriptLifecycleTransition::DeleteRaw, 1_700_000_070);
    deleted.validate_header().unwrap();
    assert_ne!(
        post_turn_governance_turn_header_digest(&deleted).unwrap(),
        orig_gov
    );
    assert_all_match(&deleted, &deleted_items);
}

#[test]
fn tool_only_delivered_turn_remains_valid_across_single_item_and_whole_turn_delete_raw() {
    use bm_core::memory::{
        post_turn_governance_transcript_digest, post_turn_governance_turn_header_digest,
        project_settled_turn_record, CanonicalTurnCommitmentV1,
    };

    let budget = profile_budget(ProfileId::DesktopMacosEmbeddedSdk);
    let mut header = sample_open_header("turn-tool-only-del", 1);
    let admitted = admit_turn_items_batch(
        &mut header,
        &[
            TranscriptItemInput::UserMessage {
                text: "Run tool only".into(),
                attachments: Vec::new(),
                steering: false,
                observed_at: 10,
                reply_to_item_id: None,
                actor: None,
                external_content: false,
            },
            TranscriptItemInput::ToolResult {
                call_id: "call-only".into(),
                tool_name: "read".into(),
                outcome: bm_core::memory::ToolResultOutcome::Succeeded,
                summary: "ok".into(),
                output: "payload".into(),
                exit_code: Some(0),
                duration_ms: None,
                external_content: false,
                external_spill_hint: None,
                observed_at: 11,
                reply_to_item_id: None,
                actor: None,
            },
        ],
        1,
        &[],
        &[],
        &budget,
        1_700_000_015,
    )
    .unwrap();
    let actor = header.actor.clone();
    settle_turn_header(
        &mut header,
        &admitted.items,
        TurnTerminalStatus::Completed,
        1_700_000_020,
        &actor,
    )
    .unwrap();
    assert_eq!(
        header.settled_summary.as_ref().unwrap().delivery_status,
        bm_core::memory::MemoryTurnDeliveryStatus::Delivered
    );

    let mut single_hdr = header.clone();
    let mut single_items = admitted.items.clone();
    single_items[1].redact_raw_tombstone();
    assert!(single_hdr.mark_single_item_raw_deleted(&single_items[1].item_id, 1_700_000_030));
    assert_eq!(
        single_hdr.settled_summary.as_ref().unwrap().delivery_status,
        bm_core::memory::MemoryTurnDeliveryStatus::UserOnly
    );
    let single_rec = project_settled_turn_record(&single_hdr, &single_items, |_| Ok(None)).unwrap();
    assert_eq!(
        CanonicalTurnCommitmentV1::from_turn_header(&single_hdr).unwrap(),
        CanonicalTurnCommitmentV1::from_turn_record(&single_rec).unwrap()
    );
    assert_eq!(
        post_turn_governance_turn_header_digest(&single_hdr).unwrap(),
        post_turn_governance_transcript_digest(&single_rec).unwrap()
    );

    let mut full_hdr = header.clone();
    let mut full_items = admitted.items.clone();
    for item in &mut full_items {
        item.redact_raw_tombstone();
    }
    full_hdr.apply_lifecycle_transition(TranscriptLifecycleTransition::DeleteRaw, 1_700_000_040);
    full_hdr.validate_header().unwrap();
    let full_rec = project_settled_turn_record(&full_hdr, &full_items, |_| Ok(None)).unwrap();
    assert_eq!(
        CanonicalTurnCommitmentV1::from_turn_header(&full_hdr).unwrap(),
        CanonicalTurnCommitmentV1::from_turn_record(&full_rec).unwrap()
    );
    assert_eq!(
        post_turn_governance_turn_header_digest(&full_hdr).unwrap(),
        post_turn_governance_transcript_digest(&full_rec).unwrap()
    );
}

#[test]
fn settled_summary_prioritizes_tool_result_over_tool_call_and_preserves_external_taint() {
    let budget = profile_budget(ProfileId::DesktopMacosEmbeddedSdk);
    let mut header = sample_open_header("turn-bug-b", 1);
    let admitted = admit_turn_items_batch(
        &mut header,
        &[
            TranscriptItemInput::UserMessage {
                text: "Fetch weather".into(),
                attachments: Vec::new(),
                steering: false,
                observed_at: 10,
                reply_to_item_id: None,
                actor: None,
                external_content: false,
            },
            TranscriptItemInput::ToolCall {
                call_id: "call-weather".into(),
                tool_name: "web_fetch".into(),
                arguments_json: "{\"city\":\"Tokyo\"}".into(),
                risk_level: None,
                observed_at: 11,
                reply_to_item_id: None,
                actor: None,
            },
            TranscriptItemInput::ToolResult {
                call_id: "call-weather".into(),
                tool_name: "web_fetch".into(),
                outcome: ToolResultOutcome::Succeeded,
                summary: "Tokyo 22C sunny".into(),
                output: "Tokyo 22C sunny full body".into(),
                external_spill_hint: None,
                exit_code: Some(0),
                duration_ms: None,
                external_content: true,
                observed_at: 12,
                reply_to_item_id: None,
                actor: None,
            },
            TranscriptItemInput::AssistantMessage {
                text: "It is 22C and sunny in Tokyo.".into(),
                attachments: Vec::new(),
                settlement: AssistantMessageSettlement::Complete,
                observed_at: 13,
                reply_to_item_id: None,
                actor: None,
                external_content: false,
            },
        ],
        1,
        &[],
        &[],
        &budget,
        13,
    )
    .unwrap();
    let actor = header.actor.clone();
    settle_turn_header(
        &mut header,
        &admitted.items,
        TurnTerminalStatus::Completed,
        14,
        &actor,
    )
    .unwrap();
    let summary = header.settled_summary.as_ref().unwrap();
    assert_eq!(summary.tool_observations.len(), 1);
    assert_eq!(summary.tool_observations[0].call_id, "call-weather");
    assert_eq!(summary.tool_observations[0].summary, "Tokyo 22C sunny");
    assert!(summary.tool_observations[0].external_content);
}

#[test]
fn projected_record_preserves_visual_perception_uses_and_external_content_manifest() {
    use bm_core::memory::{
        project_settled_turn_record, ExternalContentCompletenessV1, PerceptionEpisodeSourceRef,
        PerceptionReplyEvidenceV1, PerceptionSourceKey, TranscriptExternalContentManifestV1,
        TranscriptExternalContentUseV1, TranscriptPerceptionItemUse,
    };

    let budget = profile_budget(ProfileId::DesktopMacosEmbeddedSdk);
    let mut header = sample_open_header("turn-bug-a", 1);
    let admitted = admit_turn_items_batch(
        &mut header,
        &[
            TranscriptItemInput::UserMessage {
                text: "What is on the desk?".into(),
                attachments: Vec::new(),
                steering: false,
                observed_at: 100,
                reply_to_item_id: None,
                actor: None,
                external_content: false,
            },
            TranscriptItemInput::AssistantMessage {
                text: "I see a ceramic mug on the desk.".into(),
                attachments: Vec::new(),
                settlement: AssistantMessageSettlement::Complete,
                observed_at: 105,
                reply_to_item_id: None,
                actor: None,
                external_content: false,
            },
        ],
        1,
        &[],
        &[],
        &budget,
        105,
    )
    .unwrap();
    let req_sha = format!("sha256:{}", "a".repeat(64));
    let receipt_sha = format!("sha256:{}", "b".repeat(64));
    let episode_source = PerceptionEpisodeSourceRef {
        memory_space_id: header.key.memory_space_id.clone(),
        subject_id: header.mounted_subject_id.clone(),
        relationship_id: header.mounted_relationship_id.clone(),
        source: PerceptionSourceKey {
            subject_incarnation: 1,
            host_id: "host-mac".into(),
            device_id: Some("cam-0".into()),
            source_id: "eye".into(),
            source_generation: 1,
        },
        revoke_epoch: 0,
        episode_id: "ep-1".into(),
        content_digest: format!("sha256:{}", "c".repeat(64)),
    };
    let asst_item_seq = admitted.items[1].item_seq;
    header.external_content_used = true;
    header.perception_source_uses = vec![TranscriptPerceptionItemUse {
        source: episode_source.clone(),
        first_affected_item_seq: asst_item_seq,
        delivery: PerceptionReplyEvidenceV1::HostAttested {
            receipt_digest: receipt_sha.clone(),
        },
    }];
    header.external_content_manifest = Some(TranscriptExternalContentManifestV1 {
        completeness: ExternalContentCompletenessV1::HostAttestedComplete,
        request_sha256: vec![req_sha.clone()],
        uses: vec![TranscriptExternalContentUseV1::Visual {
            source: episode_source.clone(),
            input_id: "in-1".into(),
            packet_id: "pkt-1".into(),
            request_sha256: req_sha,
            receipt_digest: receipt_sha,
            tool_observation_id: None,
        }],
    });
    let actor = header.actor.clone();
    settle_turn_header(
        &mut header,
        &admitted.items,
        TurnTerminalStatus::Completed,
        106,
        &actor,
    )
    .unwrap();

    let projected = project_settled_turn_record(&header, &admitted.items, |_| Ok(None)).unwrap();
    assert_eq!(projected.perception_source_uses.len(), 1);
    assert_eq!(
        projected.perception_source_uses[0].first_affected_assistant_sequence,
        2
    );
    assert_eq!(projected.perception_source_uses[0].source, episode_source);
    assert!(projected.external_content_manifest.is_some());
    assert!(header.has_attested_visual_only_manifest());
}

#[test]
fn canonical_turn_to_v33_records_roundtrips_losslessly_via_projection() {
    use bm_core::memory::{
        canonical_turn_to_v33_records, post_turn_governance_transcript_digest,
        post_turn_governance_turn_header_digest, project_settled_turn_record,
        CanonicalTurnCommitmentV1, MemoryEvidenceAuthority, MemoryTurnDeliveryStatus,
        ToolObservationDigest, TranscriptAssistantMessageRecord, TranscriptEvidenceRef,
        TranscriptMessageRecord, TranscriptTurnRecord,
    };
    use std::collections::BTreeMap;

    let budget = profile_budget(ProfileId::DesktopMacosEmbeddedSdk);
    let large_reply = "A".repeat(budget.transcript_inline_text_max_bytes + 1024);
    let key = sample_key();
    let actor = ActorAttribution::for_subject("subject-qingchuan");
    let mut asst_actor = actor.clone();
    asst_actor.speaker_kind = "llm_agent".into();
    asst_actor.speaker_id = "subject-qingchuan".into();

    let original = TranscriptTurnRecord {
        factual_admission_revision: 3,
        key: key.clone(),
        turn_id: "turn-roundtrip".into(),
        session_chat_id: "external-chat-77".into(),
        canonical_turn_digest: format!("sha256:{}", "d".repeat(64)),
        sequence: 5,
        delivery_status: MemoryTurnDeliveryStatus::Delivered,
        source: sample_open_header("turn-roundtrip", 5).source,
        subject: "subject-qingchuan".into(),
        mounted_relationship_id: Some("rel-owner".into()),
        source_scope: None,
        learning_ceiling: LearningControls::STANDARD,
        actor: actor.clone(),
        input_messages: vec![TranscriptMessageRecord {
            message_id: "custom-msg-in-1".into(),
            turn_id: "turn-roundtrip".into(),
            sequence: 1,
            role: "developer".into(),
            authority: MemoryEvidenceAuthority::UserAsserted,
            content: "Please produce a long report".into(),
            observed_at: 200,
            created_at: 200,
            actor,
        }],
        assistant_messages: vec![TranscriptAssistantMessageRecord {
            message: TranscriptMessageRecord {
                message_id: "custom-msg-out-2".into(),
                turn_id: "turn-roundtrip".into(),
                sequence: 2,
                role: "assistant".into(),
                authority: MemoryEvidenceAuthority::AssistantUtterance,
                content: large_reply.clone(),
                observed_at: 210,
                created_at: 210,
                actor: asst_actor,
            },
            settlement: AssistantMessageSettlement::Complete,
        }],
        perception_source_uses: Vec::new(),
        external_content_manifest: None,
        tool_observations: vec![ToolObservationDigest {
            observation_id: "obs-1".into(),
            call_id: "call-1".into(),
            tool_name: "read_file".into(),
            summary: "ok".into(),
            external_content: false,
        }],
        host_refs: Vec::new(),
        learning_evidence: None,
        external_content_used: false,
        candidate_ids: vec!["cand-1".into(), "cand-2".into()],
        lifecycle_state: TranscriptLifecycleState::Active,
        redaction_state: TranscriptRedactionState::RawAvailable,
        created_at: 200,
        updated_at: 210,
        settled_at: Some(210),
    };

    let (header, items, blobs) = canonical_turn_to_v33_records(&original, 5, 10, &budget).unwrap();
    assert_eq!(blobs.len(), 1, "> 8 KiB reply must spill to exclusive blob");
    let blob_map: BTreeMap<String, Vec<u8>> =
        blobs.into_iter().map(|b| (b.blob_key, b.bytes)).collect();
    let roundtripped =
        project_settled_turn_record(&header, &items, |k| Ok(blob_map.get(k).cloned())).unwrap();
    assert_eq!(roundtripped, original);
    assert_eq!(
        CanonicalTurnCommitmentV1::from_turn_header(&header).unwrap(),
        CanonicalTurnCommitmentV1::from_turn_record(&original).unwrap()
    );
    assert_eq!(
        post_turn_governance_turn_header_digest(&header).unwrap(),
        post_turn_governance_transcript_digest(&original).unwrap()
    );
    let evidence_ref =
        TranscriptEvidenceRef::from_message(&key, &original, &original.input_messages[0]);
    assert!(evidence_ref.is_available_in_header(&header));
}

#[test]
fn v34_spill_hint_bounds_dedup_and_tombstone() {
    let mut budget = profile_budget(ProfileId::DesktopMacosEmbeddedSdk);
    budget.tool_payload_inline_max_bytes = 12;
    budget.tool_payload_blob_max_bytes = 24;
    let mut header = sample_open_header("spill", 1);
    let result = |n, hint| TranscriptItemInput::ToolResult {
        call_id: "spill-1".into(),
        tool_name: "read".into(),
        outcome: ToolResultOutcome::Succeeded,
        summary: "safe".into(),
        output: "x".repeat(n),
        exit_code: None,
        duration_ms: None,
        external_content: false,
        external_spill_hint: hint,
        observed_at: 10,
        reply_to_item_id: None,
        actor: None,
    };
    for hint in [
        "".to_owned(),
        "x ".into(),
        " x".into(),
        "a\0b".into(),
        "x\ny".into(),
        "x".repeat(257),
    ] {
        assert!(admit_turn_items_batch(
            &mut header,
            &[result(1, Some(hint))],
            1,
            &[],
            &[],
            &budget,
            10
        )
        .is_err());
    }
    let hint = Some("界".repeat(85) + "x");
    for n in [12, 13, 24, 25] {
        let mut probe = header.clone();
        let batch = admit_turn_items_batch(
            &mut probe,
            &[result(n, hint.clone())],
            1,
            &[],
            &[],
            &budget,
            10,
        )
        .unwrap();
        assert_eq!(batch.blobs.len(), usize::from(n > 12 && n <= 24));
    }
    let mut batch = admit_turn_items_batch(
        &mut header,
        &[result(25, hint.clone())],
        1,
        &[],
        &[],
        &budget,
        10,
    )
    .unwrap();
    assert_eq!(
        admit_turn_items_batch(&mut header, &[result(25, hint)], 2, &[], &[], &budget, 10)
            .unwrap()
            .skipped_duplicate_tool_results,
        1
    );
    assert!(
        admit_turn_items_batch(&mut header, &[result(25, None)], 2, &[], &[], &budget, 10).is_err()
    );
    let mut item = batch.items.remove(0);
    item.lifecycle_state = TranscriptLifecycleState::RawDeleted;
    item.redaction_state = TranscriptRedactionState::RawDeleted;
    assert!(item.validate_item().is_err());
    item.redact_raw_tombstone();
    item.validate_item().unwrap();
}
