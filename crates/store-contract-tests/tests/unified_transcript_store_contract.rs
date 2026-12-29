mod support;

use bm_core::budget::{
    compile_runtime_budget, RuntimeBudgetInput, RuntimeStoreMedium, StaticPlatformManifest,
    TranscriptGovernanceBudget,
};
use bm_core::feature_gate::{ProfileId, TargetFeature};
#[cfg(feature = "sqlite-store")]
use bm_core::memory::TranscriptTurnHeader;
use bm_core::memory::{
    AppendTurnItemsIntent, AssistantMessageSettlement, BeginTurnIntent, ConversationKey,
    ConversationLifecycleState, CreateConversationIntent, FinishTurnIntent, IngressKind,
    MemoryTurnProtocol, MemoryTurnSource, ReadTranscriptBlobQuery, StaleOpenTurnPolicy,
    TextBodyRef, ToolResultOutcome, TranscriptBlobSlot, TranscriptItemInput, TranscriptItemPayload,
    TranscriptLifecycleGranularity, TranscriptLifecycleState, TranscriptLifecycleTransition,
    TranscriptRedactionState, TranscriptReplayView, TurnPhase, TurnTerminalStatus,
    UpdateConversationMetaIntent,
};
use bm_core::orchestrator::PressureLevel;
use bm_core::resource::{
    RuntimeResourceProbeSource, RuntimeResourceSnapshot, RuntimeResourceUnavailableReason,
};
#[cfg(feature = "sqlite-store")]
use bm_sdk::nonproduction_replay_harness::{
    export_memory_space, import_memory_space, CONVERSATION_META_NAMESPACE,
    CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE, CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
};
use bm_sdk::nonproduction_replay_harness::{StoreBackendConfig, StoreEventScope, StorePlatform};
#[cfg(feature = "sqlite-store")]
use bm_sdk::{
    MemoryArchiveScope, MemoryCapabilityPolicy, MemoryClock, MemoryIdentity, MemoryPrivacyPolicy,
    MemoryRuntime, MemoryScope, MemorySpaceExportRequest, MemorySpaceImportRequest,
    MemorySpacePrivateMaterialPolicy, MemoryStoreHandle, NoopMemoryAuditSink,
};
#[cfg(feature = "sqlite-store")]
use std::ops::ControlFlow;
#[cfg(feature = "sqlite-store")]
use std::sync::Arc;

const SPACE: &str = "space:v32-contract";
const SUBJECT: &str = "subject:v32-contract";
const CHANNEL: &str = "llm.gateway";

fn desktop_budget() -> TranscriptGovernanceBudget {
    let profile = ProfileId::DesktopMacosEmbeddedSdk;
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
    compile_runtime_budget(RuntimeBudgetInput {
        profile,
        resource_snapshot: snapshot,
        static_platform_manifest: manifest,
        provider_model_context_limit: None,
    })
    .transcript_governance_budget
}

fn turn_source() -> MemoryTurnSource {
    MemoryTurnSource {
        ingress: IngressKind::User,
        channel: CHANNEL.to_string(),
        provider: Some("native".to_string()),
        protocol: MemoryTurnProtocol::Native,
        endpoint: None,
        model_alias: None,
        model_resolved: None,
        request_id: Some("req-v32".to_string()),
        client_conversation_hint: None,
    }
}

fn conv_key(name: &str) -> ConversationKey {
    ConversationKey::new(SPACE, CHANNEL, name).expect("conversation key")
}

fn test_event_scope() -> StoreEventScope {
    StoreEventScope::new("v32-archive", "v32-contract", CHANNEL, "conv-archive")
        .with_memory_space(SPACE)
        .with_subject(SUBJECT)
}

#[cfg(feature = "sqlite-store")]
fn temp_sqlite_path(tag: &str) -> (std::path::PathBuf, std::path::PathBuf) {
    let root = std::env::temp_dir().join(format!(
        "bm-v32-store-contract-{tag}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let db_path = root.join("store.sqlite3");
    (root, db_path)
}

#[cfg(feature = "sqlite-store")]
fn sqlite_config(path: &std::path::Path) -> StoreBackendConfig {
    StoreBackendConfig::sqlite(path, support::native_persistent_profile())
        .unwrap()
        .with_event_scope(test_event_scope())
}

fn in_memory_platform() -> StorePlatform {
    let cfg = StoreBackendConfig::in_memory(
        ProfileId::native_dev_full().expect("native dev-full profile"),
    )
    .unwrap()
    .with_event_scope(test_event_scope());
    support::open_store_in_memory(cfg).unwrap()
}

fn make_cjk_text(target_bytes: usize, tag: &str) -> String {
    let unit = format!("甲虫记忆统一真源测试段落{tag}");
    let mut out = String::with_capacity(target_bytes + unit.len());
    while out.len() + unit.len() <= target_bytes {
        out.push_str(&unit);
    }
    while out.len() < target_bytes {
        out.push('a');
    }
    out
}

fn run_parity_flow(platform: &StorePlatform, budget: &TranscriptGovernanceBudget) -> String {
    let key = conv_key("conv-parity");
    let created = platform
        .v32_create_conversation(
            SUBJECT,
            &CreateConversationIntent {
                key: key.clone(),
                title: Some("初始标题".to_string()),
                external_thread_id: Some("thread-ext-1".to_string()),
                now_secs: 1_000,
            },
            None,
        )
        .unwrap();
    assert_eq!(created.revision, 1);
    assert_eq!(created.external_thread_id.as_deref(), Some("thread-ext-1"));

    let updated = platform
        .v32_update_conversation_meta(
            SUBJECT,
            &UpdateConversationMetaIntent {
                key: key.clone(),
                title: Some(Some("更新标题".to_string())),
                lifecycle: Some(ConversationLifecycleState::Active),
                external_thread_id: None,
                now_secs: 1_001,
            },
            None,
        )
        .unwrap();
    assert_eq!(updated.revision, 2);
    assert_eq!(updated.title.as_deref(), Some("更新标题"));

    let big_user_text = make_cjk_text(256 * 1024, "U1");
    let begin_intent = BeginTurnIntent {
        key: key.clone(),
        turn_id: "turn-1".to_string(),
        initial_items: vec![TranscriptItemInput::UserMessage {
            text: big_user_text.clone(),
            attachments: Vec::new(),
            steering: false,
            observed_at: 1_002,
            reply_to_item_id: None,
            actor: None,
            external_content: false,
        }],
        stale_open_turn_policy: StaleOpenTurnPolicy::Reject,
        parent_turn_id: None,
        supersedes_turn_id: None,
        actor: None,
        source: turn_source(),
        mounted_relationship_id: None,
        host_refs: Vec::new(),
        now_secs: 1_002,
    };
    let begin = platform
        .v32_begin_turn(SUBJECT, &begin_intent, budget)
        .unwrap();
    assert!(!begin.already_committed);
    assert_eq!(begin.header.turn_phase, TurnPhase::Open);
    assert_eq!(begin.items.len(), 1);
    let user_item_id = begin.items[0].item_id.clone();
    let blob_key = match &begin.items[0].payload {
        TranscriptItemPayload::UserMessage(body) => match &body.text {
            TextBodyRef::BlobBacked {
                blob_key, byte_len, ..
            } => {
                assert_eq!(*byte_len, big_user_text.len() as u64);
                blob_key.clone()
            }
            TextBodyRef::Inline { .. } => panic!("256 KiB message must be BlobBacked"),
        },
        other => panic!("expected UserMessage, got {other:?}"),
    };

    // Idempotent retry of begin_turn with identical 256 KiB payload.
    let retry_begin = platform
        .v32_begin_turn(SUBJECT, &begin_intent, budget)
        .unwrap();
    assert!(retry_begin.already_committed);
    assert_eq!(retry_begin.items.len(), 1);

    // Pure ToolCall append + idempotency retry.
    let call_append = AppendTurnItemsIntent {
        key: key.clone(),
        turn_id: "turn-1".to_string(),
        append_op_id: "op-call-1".to_string(),
        items: vec![TranscriptItemInput::ToolCall {
            call_id: "call-1".to_string(),
            tool_name: "read_file".to_string(),
            arguments_json: r#"{"path":"README.md"}"#.to_string(),
            risk_level: None,
            observed_at: 1_003,
            reply_to_item_id: Some(user_item_id.clone()),
            actor: None,
        }],
        perception_source_uses: Vec::new(),
        external_content_manifest: None,
        now_secs: 1_003,
    };
    let appended_call = platform
        .v32_append_turn_items(SUBJECT, &call_append, budget)
        .unwrap();
    assert!(!appended_call.already_applied);
    assert_eq!(appended_call.header.open_tool_call_ids, vec!["call-1"]);

    let retry_append = platform
        .v32_append_turn_items(SUBJECT, &call_append, budget)
        .unwrap();
    assert!(retry_append.already_applied);

    // ToolResult + AssistantMessage append.
    platform
        .v32_append_turn_items(
            SUBJECT,
            &AppendTurnItemsIntent {
                key: key.clone(),
                turn_id: "turn-1".to_string(),
                append_op_id: "op-res-1".to_string(),
                items: vec![
                    TranscriptItemInput::ToolResult {
                        call_id: "call-1".to_string(),
                        tool_name: "read_file".to_string(),
                        outcome: ToolResultOutcome::Succeeded,
                        summary: "ok".to_string(),
                        output: "file content ok".to_string(),
                        exit_code: Some(0),
                        duration_ms: None,
                        external_content: false,
                        external_spill_hint: None,
                        observed_at: 1_004,
                        reply_to_item_id: None,
                        actor: None,
                    },
                    TranscriptItemInput::AssistantMessage {
                        text: "已经读取完成。".to_string(),
                        attachments: Vec::new(),
                        settlement: AssistantMessageSettlement::Complete,
                        observed_at: 1_005,
                        reply_to_item_id: Some(user_item_id.clone()),
                        actor: None,
                        external_content: false,
                    },
                ],
                perception_source_uses: Vec::new(),
                external_content_manifest: None,
                now_secs: 1_005,
            },
            budget,
        )
        .unwrap();

    let finished = platform
        .v32_finish_turn(
            SUBJECT,
            &FinishTurnIntent {
                key: key.clone(),
                turn_id: "turn-1".to_string(),
                terminal_status: TurnTerminalStatus::Completed,
                execution_observation: None,
                learning_input: None,
                selection_receipt_id: None,
                now_secs: 1_006,
            },
            budget,
        )
        .unwrap();
    assert!(finished.permits_post_turn_learning);
    assert_eq!(finished.header.item_count, 4);
    assert!(finished.header.open_tool_call_ids.is_empty());
    assert!(finished.meta.active_turn_id.is_none());

    // Intra-turn pagination (2 items per page across 4 items).
    let page1 = platform
        .v32_read_turn_items_page(SUBJECT, &key, "turn-1", None, 2)
        .unwrap();
    assert_eq!(page1.items_page.items.len(), 2);
    assert!(page1.items_page.has_more);
    let page2 = platform
        .v32_read_turn_items_page(
            SUBJECT,
            &key,
            "turn-1",
            page1.items_page.next_item_cursor.as_ref(),
            2,
        )
        .unwrap();
    assert_eq!(page2.items_page.items.len(), 2);
    assert!(!page2.items_page.has_more);

    // Exact 256 KiB blob hydration.
    let hydrated = platform
        .v32_read_transcript_blob(
            SUBJECT,
            &ReadTranscriptBlobQuery {
                key,
                turn_id: "turn-1".to_string(),
                item_id: user_item_id,
                slot: TranscriptBlobSlot::TextBody,
                blob_key: blob_key.clone(),
                view: TranscriptReplayView::HostUi,
                offset: 0,
                max_bytes: None,
            },
        )
        .unwrap();
    assert_eq!(hydrated.bytes, big_user_text.as_bytes());
    blob_key
}

#[test]
fn in_memory_and_sqlite_parity_for_create_begin_append_finish_and_blob_hydration() {
    let budget = desktop_budget();
    let mem = in_memory_platform();
    #[allow(unused_variables)]
    let mem_blob = run_parity_flow(&mem, &budget);

    #[cfg(feature = "sqlite-store")]
    {
        let (root, path) = temp_sqlite_path("parity");
        let cfg = sqlite_config(&path);
        let sql_blob = {
            let platform = support::open_store(cfg.clone()).unwrap();
            run_parity_flow(&platform, &budget)
        };
        assert_eq!(mem_blob, sql_blob);
        let verify = MemoryStoreHandle::verify_sqlite(&cfg).unwrap();
        assert!(verify.is_valid(), "sqlite verify failed: {verify:#?}");

        // Reopen and verify persisted page + blob.
        let reopened = support::open_store(cfg).unwrap();
        let page = reopened
            .v32_read_turn_items_page(SUBJECT, &conv_key("conv-parity"), "turn-1", None, 10)
            .unwrap();
        assert_eq!(page.items_page.items.len(), 4);
        let hydrated = reopened
            .v32_read_transcript_blob(
                SUBJECT,
                &ReadTranscriptBlobQuery {
                    key: conv_key("conv-parity"),
                    turn_id: "turn-1".to_string(),
                    item_id: page.items_page.items[0].item_id.clone(),
                    slot: TranscriptBlobSlot::TextBody,
                    blob_key: sql_blob,
                    view: TranscriptReplayView::HostUi,
                    offset: 0,
                    max_bytes: None,
                },
            )
            .unwrap();
        assert_eq!(hydrated.byte_len, (256 * 1024) as u64);
        let _ = std::fs::remove_dir_all(&root);
    }
}

fn run_auto_interrupt_flow(platform: &StorePlatform, budget: &TranscriptGovernanceBudget) {
    let key = conv_key("conv-auto-interrupt");
    platform
        .v32_begin_turn(
            SUBJECT,
            &BeginTurnIntent {
                key: key.clone(),
                turn_id: "turn-stale".to_string(),
                initial_items: vec![
                    TranscriptItemInput::UserMessage {
                        text: "执行高危检查任务".to_string(),
                        attachments: Vec::new(),
                        steering: false,
                        observed_at: 2_000,
                        reply_to_item_id: None,
                        actor: None,
                        external_content: false,
                    },
                    TranscriptItemInput::ToolCall {
                        call_id: "call-orphan".to_string(),
                        tool_name: "shell_exec".to_string(),
                        arguments_json: r#"{"cmd":"ls"}"#.to_string(),
                        risk_level: None,
                        observed_at: 2_001,
                        reply_to_item_id: None,
                        actor: None,
                    },
                ],
                stale_open_turn_policy: StaleOpenTurnPolicy::Reject,
                parent_turn_id: None,
                supersedes_turn_id: None,
                actor: None,
                source: turn_source(),
                mounted_relationship_id: None,
                host_refs: Vec::new(),
                now_secs: 2_001,
            },
            budget,
        )
        .unwrap();

    // Reject policy must fail while stale turn is open.
    let rejected = platform.v32_begin_turn(
        SUBJECT,
        &BeginTurnIntent {
            key: key.clone(),
            turn_id: "turn-next".to_string(),
            initial_items: vec![TranscriptItemInput::UserMessage {
                text: "重新开始".to_string(),
                attachments: Vec::new(),
                steering: false,
                observed_at: 2_010,
                reply_to_item_id: None,
                actor: None,
                external_content: false,
            }],
            stale_open_turn_policy: StaleOpenTurnPolicy::Reject,
            parent_turn_id: None,
            supersedes_turn_id: None,
            actor: None,
            source: turn_source(),
            mounted_relationship_id: None,
            host_refs: Vec::new(),
            now_secs: 2_010,
        },
        budget,
    );
    assert!(rejected.is_err());

    // AutoInterrupt settles stale turn + synthesizes orphan ToolResult atomically.
    let healed = platform
        .v32_begin_turn(
            SUBJECT,
            &BeginTurnIntent {
                key: key.clone(),
                turn_id: "turn-next".to_string(),
                initial_items: vec![TranscriptItemInput::UserMessage {
                    text: "重新开始".to_string(),
                    attachments: Vec::new(),
                    steering: false,
                    observed_at: 2_010,
                    reply_to_item_id: None,
                    actor: None,
                    external_content: false,
                }],
                stale_open_turn_policy: StaleOpenTurnPolicy::AutoInterrupt,
                parent_turn_id: None,
                supersedes_turn_id: None,
                actor: None,
                source: turn_source(),
                mounted_relationship_id: None,
                host_refs: Vec::new(),
                now_secs: 2_010,
            },
            budget,
        )
        .unwrap();
    assert_eq!(
        healed.auto_interrupted_turn_id.as_deref(),
        Some("turn-stale")
    );
    assert_eq!(healed.meta.active_turn_id.as_deref(), Some("turn-next"));
    assert_eq!(healed.meta.last_settled_turn_seq, 1);

    let stale_view = platform
        .v32_read_turn_items_page(SUBJECT, &key, "turn-stale", None, 10)
        .unwrap();
    assert_eq!(
        stale_view.header.turn_phase,
        TurnPhase::Settled(TurnTerminalStatus::InterruptedByCrash)
    );
    assert!(!stale_view.header.permits_post_turn_learning());
    assert!(stale_view.header.open_tool_call_ids.is_empty());
    assert_eq!(stale_view.items_page.items.len(), 3);
    assert!(stale_view.items_page.items[2].synthetic);
    match &stale_view.items_page.items[2].payload {
        TranscriptItemPayload::ToolResult(body) => {
            assert_eq!(body.call_id, "call-orphan");
            assert_eq!(body.outcome, ToolResultOutcome::InterruptedOrOrphaned);
        }
        other => panic!("expected synthetic ToolResult, got {other:?}"),
    }
}

#[test]
fn auto_interrupt_settles_stale_open_turn_and_orphans_atomically() {
    let budget = desktop_budget();
    let mem = in_memory_platform();
    run_auto_interrupt_flow(&mem, &budget);

    #[cfg(feature = "sqlite-store")]
    {
        let (root, path) = temp_sqlite_path("auto-interrupt");
        let cfg = sqlite_config(&path);
        let platform = support::open_store(cfg.clone()).unwrap();
        run_auto_interrupt_flow(&platform, &budget);
        drop(platform);
        let verify = MemoryStoreHandle::verify_sqlite(&cfg).unwrap();
        assert!(verify.is_valid(), "sqlite verify failed: {verify:#?}");
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(feature = "sqlite-store")]
#[test]
fn sqlite_100_step_open_loop_keeps_rollback_journal_write_amplification_o1() {
    let budget = desktop_budget();
    let (root, path) = temp_sqlite_path("o1-journal");
    let cfg = sqlite_config(&path);
    let platform = support::open_store(cfg.clone()).unwrap();
    let key = conv_key("conv-100-steps");

    platform
        .v32_begin_turn(
            SUBJECT,
            &BeginTurnIntent {
                key: key.clone(),
                turn_id: "turn-loop".to_string(),
                initial_items: vec![TranscriptItemInput::UserMessage {
                    text: "请执行 100 步自动化检查".to_string(),
                    attachments: Vec::new(),
                    steering: false,
                    observed_at: 3_000,
                    reply_to_item_id: None,
                    actor: None,
                    external_content: false,
                }],
                stale_open_turn_policy: StaleOpenTurnPolicy::Reject,
                parent_turn_id: None,
                supersedes_turn_id: None,
                actor: None,
                source: turn_source(),
                mounted_relationship_id: None,
                host_refs: Vec::new(),
                now_secs: 3_000,
            },
            &budget,
        )
        .unwrap();

    let mut step_growths = Vec::with_capacity(100);
    let mut prev_total_bytes: Option<u64> = None;
    for step in 1..=100u64 {
        let report = platform
            .v32_append_turn_items(
                SUBJECT,
                &AppendTurnItemsIntent {
                    key: key.clone(),
                    turn_id: "turn-loop".to_string(),
                    append_op_id: format!("step-{step:03}"),
                    items: vec![
                        TranscriptItemInput::ToolCall {
                            call_id: format!("call-{step:03}"),
                            tool_name: "inspect_sensor".to_string(),
                            arguments_json: format!(r#"{{"step":{step}}}"#),
                            risk_level: None,
                            observed_at: 3_000 + step,
                            reply_to_item_id: None,
                            actor: None,
                        },
                        TranscriptItemInput::ToolResult {
                            call_id: format!("call-{step:03}"),
                            tool_name: "inspect_sensor".to_string(),
                            outcome: ToolResultOutcome::Succeeded,
                            summary: format!("step {step} ok"),
                            output: format!("sensor reading #{step}: nominal"),
                            exit_code: Some(0),
                            duration_ms: None,
                            external_content: false,
                            external_spill_hint: None,
                            observed_at: 3_000 + step,
                            reply_to_item_id: None,
                            actor: None,
                        },
                    ],
                    perception_source_uses: Vec::new(),
                    external_content_manifest: None,
                    now_secs: 3_000 + step,
                },
                &budget,
            )
            .unwrap();
        let sqlite_cap = report
            .mutation_report
            .expect("mutation report")
            .budget_report
            .sqlite
            .expect("sqlite budget report");
        let total = sqlite_cap
            .main_file_bytes
            .saturating_add(sqlite_cap.wal_file_bytes);
        let delta = prev_total_bytes.map_or(0, |prev| total.saturating_sub(prev));
        prev_total_bytes = Some(total);
        step_growths.push(delta);
    }

    let early_max = step_growths[1..10].iter().copied().max().unwrap_or(0);
    let late_max = step_growths[80..].iter().copied().max().unwrap_or(0);
    eprintln!(
        "v32_100_step_wal_deltas: early_max={early_max}B late_max={late_max}B step2={}B step50={}B step100={}B",
        step_growths[1], step_growths[49], step_growths[99]
    );
    assert!(
        late_max <= early_max.saturating_mul(2).saturating_add(32 * 1024),
        "expected O(1) SQLite WAL write amplification across 100 steps: early_max={early_max}, late_max={late_max}"
    );

    let finished = platform
        .v32_finish_turn(
            SUBJECT,
            &FinishTurnIntent {
                key,
                turn_id: "turn-loop".to_string(),
                terminal_status: TurnTerminalStatus::Completed,
                execution_observation: None,
                learning_input: None,
                selection_receipt_id: None,
                now_secs: 3_200,
            },
            &budget,
        )
        .unwrap();
    assert_eq!(finished.header.item_count, 201);
    drop(platform);

    let verify = MemoryStoreHandle::verify_sqlite(&cfg).unwrap();
    assert!(verify.is_valid(), "sqlite verify failed: {verify:#?}");
    let _ = std::fs::remove_dir_all(&root);
}

fn run_single_item_delete_raw_flow(platform: &StorePlatform, budget: &TranscriptGovernanceBudget) {
    let key = conv_key("conv-delete-item");
    let identical_32k = make_cjk_text(32 * 1024, "SAME");

    let begin = platform
        .v32_begin_turn(
            SUBJECT,
            &BeginTurnIntent {
                key: key.clone(),
                turn_id: "turn-del".to_string(),
                initial_items: vec![TranscriptItemInput::UserMessage {
                    text: identical_32k.clone(),
                    attachments: Vec::new(),
                    steering: false,
                    observed_at: 4_000,
                    reply_to_item_id: None,
                    actor: None,
                    external_content: false,
                }],
                stale_open_turn_policy: StaleOpenTurnPolicy::Reject,
                parent_turn_id: None,
                supersedes_turn_id: None,
                actor: None,
                source: turn_source(),
                mounted_relationship_id: None,
                host_refs: Vec::new(),
                now_secs: 4_000,
            },
            budget,
        )
        .unwrap();
    let item1 = &begin.items[0];
    let blob1 = item1.owned_blob_keys()[0].clone();

    let appended = platform
        .v32_append_turn_items(
            SUBJECT,
            &AppendTurnItemsIntent {
                key: key.clone(),
                turn_id: "turn-del".to_string(),
                append_op_id: "op-item2".to_string(),
                items: vec![TranscriptItemInput::AssistantMessage {
                    text: identical_32k.clone(),
                    attachments: Vec::new(),
                    settlement: AssistantMessageSettlement::Complete,
                    observed_at: 4_001,
                    reply_to_item_id: Some(item1.item_id.clone()),
                    actor: None,
                    external_content: false,
                }],
                perception_source_uses: Vec::new(),
                external_content_manifest: None,
                now_secs: 4_001,
            },
            budget,
        )
        .unwrap();
    let item2 = &appended.items[0];
    let blob2 = item2.owned_blob_keys()[0].clone();
    assert_ne!(blob1, blob2, "exclusive blobs must never be deduplicated");

    platform
        .v32_finish_turn(
            SUBJECT,
            &FinishTurnIntent {
                key: key.clone(),
                turn_id: "turn-del".to_string(),
                terminal_status: TurnTerminalStatus::Completed,
                execution_observation: None,
                learning_input: None,
                selection_receipt_id: None,
                now_secs: 4_002,
            },
            budget,
        )
        .unwrap();

    let del = platform
        .v32_delete_raw(
            SUBJECT,
            &key,
            &TranscriptLifecycleGranularity::Item {
                turn_id: "turn-del".to_string(),
                item_id: item1.item_id.clone(),
            },
            4_005,
        )
        .unwrap();
    assert_eq!(del.deleted_blobs, 1);
    assert_eq!(del.affected_items, 1);

    platform
        .v32_verify_raw_deleted(SUBJECT, &key, "turn-del")
        .unwrap();

    // Tombstone preserves item_seq, item_id, and reply_to_item_id chain while clearing raw content.
    let view = platform
        .v32_read_turn_items_page(SUBJECT, &key, "turn-del", None, 10)
        .unwrap();
    assert_eq!(view.items_page.items.len(), 2);
    assert_eq!(
        view.items_page.items[0].lifecycle_state,
        TranscriptLifecycleState::RawDeleted
    );
    assert_eq!(
        view.items_page.items[0].redaction_state,
        TranscriptRedactionState::RawDeleted
    );
    assert_eq!(view.items_page.items[0].item_seq, item1.item_seq);
    assert_eq!(view.items_page.items[0].item_id, item1.item_id);
    assert_eq!(
        view.items_page.items[1].reply_to_item_id.as_deref(),
        Some(item1.item_id.as_str())
    );

    // Item 1 blob read must fail; Item 2 identical 32 KiB blob must stay intact.
    assert!(platform
        .v32_read_transcript_blob(
            SUBJECT,
            &ReadTranscriptBlobQuery {
                key: key.clone(),
                turn_id: "turn-del".to_string(),
                item_id: item1.item_id.clone(),
                slot: TranscriptBlobSlot::TextBody,
                blob_key: blob1,
                view: TranscriptReplayView::HostUi,
                offset: 0,
                max_bytes: None,
            },
        )
        .is_err());
    let hydrated2 = platform
        .v32_read_transcript_blob(
            SUBJECT,
            &ReadTranscriptBlobQuery {
                key,
                turn_id: "turn-del".to_string(),
                item_id: item2.item_id.clone(),
                slot: TranscriptBlobSlot::TextBody,
                blob_key: blob2,
                view: TranscriptReplayView::HostUi,
                offset: 0,
                max_bytes: None,
            },
        )
        .unwrap();
    assert_eq!(hydrated2.bytes, identical_32k.as_bytes());
}

#[test]
fn single_item_delete_raw_physically_erases_exclusive_blob_and_terms_while_keeping_tombstone() {
    let budget = desktop_budget();
    let mem = in_memory_platform();
    run_single_item_delete_raw_flow(&mem, &budget);

    #[cfg(feature = "sqlite-store")]
    {
        let (root, path) = temp_sqlite_path("delete-raw-item");
        let cfg = sqlite_config(&path);
        let platform = support::open_store(cfg.clone()).unwrap();
        run_single_item_delete_raw_flow(&platform, &budget);
        drop(platform);
        let verify = MemoryStoreHandle::verify_sqlite(&cfg).unwrap();
        assert!(verify.is_valid(), "sqlite verify failed: {verify:#?}");
        let _ = std::fs::remove_dir_all(&root);
    }
}

fn run_superseded_non_resurrection_flow(
    platform: &StorePlatform,
    budget: &TranscriptGovernanceBudget,
) {
    let key = conv_key("conv-superseded");
    platform
        .v32_begin_turn(
            SUBJECT,
            &BeginTurnIntent {
                key: key.clone(),
                turn_id: "turn-1".to_string(),
                initial_items: vec![TranscriptItemInput::UserMessage {
                    text: "旧版本回答需求".to_string(),
                    attachments: Vec::new(),
                    steering: false,
                    observed_at: 5_000,
                    reply_to_item_id: None,
                    actor: None,
                    external_content: false,
                }],
                stale_open_turn_policy: StaleOpenTurnPolicy::Reject,
                parent_turn_id: None,
                supersedes_turn_id: None,
                actor: None,
                source: turn_source(),
                mounted_relationship_id: None,
                host_refs: Vec::new(),
                now_secs: 5_000,
            },
            budget,
        )
        .unwrap();
    platform
        .v32_finish_turn(
            SUBJECT,
            &FinishTurnIntent {
                key: key.clone(),
                turn_id: "turn-1".to_string(),
                terminal_status: TurnTerminalStatus::Completed,
                execution_observation: None,
                learning_input: None,
                selection_receipt_id: None,
                now_secs: 5_001,
            },
            budget,
        )
        .unwrap();

    // Regenerate turn-2 superseding turn-1.
    platform
        .v32_begin_turn(
            SUBJECT,
            &BeginTurnIntent {
                key: key.clone(),
                turn_id: "turn-2".to_string(),
                initial_items: vec![TranscriptItemInput::UserMessage {
                    text: "新版本重写需求".to_string(),
                    attachments: Vec::new(),
                    steering: false,
                    observed_at: 5_010,
                    reply_to_item_id: None,
                    actor: None,
                    external_content: false,
                }],
                stale_open_turn_policy: StaleOpenTurnPolicy::Reject,
                parent_turn_id: None,
                supersedes_turn_id: Some("turn-1".to_string()),
                actor: None,
                source: turn_source(),
                mounted_relationship_id: None,
                host_refs: Vec::new(),
                now_secs: 5_010,
            },
            budget,
        )
        .unwrap();
    platform
        .v32_finish_turn(
            SUBJECT,
            &FinishTurnIntent {
                key: key.clone(),
                turn_id: "turn-2".to_string(),
                terminal_status: TurnTerminalStatus::Completed,
                execution_observation: None,
                learning_input: None,
                selection_receipt_id: None,
                now_secs: 5_011,
            },
            budget,
        )
        .unwrap();

    let t1_after_regen = platform
        .v32_read_turn_items_page(SUBJECT, &key, "turn-1", None, 10)
        .unwrap();
    assert_eq!(
        t1_after_regen.header.lifecycle_state,
        TranscriptLifecycleState::Superseded
    );
    assert_eq!(
        t1_after_regen.items_page.items[0].lifecycle_state,
        TranscriptLifecycleState::Superseded
    );

    // DeleteRaw regenerated turn-2 -> turn-1 MUST remain Superseded and cannot Restore.
    platform
        .v32_delete_raw(
            SUBJECT,
            &key,
            &TranscriptLifecycleGranularity::Turn {
                turn_id: "turn-2".to_string(),
            },
            5_020,
        )
        .unwrap();
    let t1_after_del = platform
        .v32_read_turn_items_page(SUBJECT, &key, "turn-1", None, 10)
        .unwrap();
    assert_eq!(
        t1_after_del.header.lifecycle_state,
        TranscriptLifecycleState::Superseded
    );
    assert!(platform
        .v32_transition_lifecycle(
            SUBJECT,
            &key,
            &TranscriptLifecycleGranularity::Turn {
                turn_id: "turn-1".to_string(),
            },
            TranscriptLifecycleTransition::Restore,
            5_021,
            budget,
        )
        .is_err());
}

#[test]
fn superseded_turn_never_resurrects_when_regenerated_turn_is_deleted() {
    let budget = desktop_budget();
    let mem = in_memory_platform();
    run_superseded_non_resurrection_flow(&mem, &budget);

    #[cfg(feature = "sqlite-store")]
    {
        let (root, path) = temp_sqlite_path("superseded");
        let cfg = sqlite_config(&path);
        let platform = support::open_store(cfg.clone()).unwrap();
        run_superseded_non_resurrection_flow(&platform, &budget);
        drop(platform);
        let verify = MemoryStoreHandle::verify_sqlite(&cfg).unwrap();
        assert!(verify.is_valid(), "sqlite verify failed: {verify:#?}");
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(feature = "sqlite-store")]
struct FixedArchiveClock;

#[cfg(feature = "sqlite-store")]
impl MemoryClock for FixedArchiveClock {
    fn now_secs(&self) -> u64 {
        6_100
    }
}

#[cfg(feature = "sqlite-store")]
fn archive_runtime(handle: &MemoryStoreHandle) -> MemoryRuntime {
    MemoryRuntime::builder()
        .identity(MemoryIdentity::new("v32-archive", "v32-contract").unwrap())
        .subject_id(SUBJECT)
        .scope(MemoryScope::new(CHANNEL, "conv-archive").unwrap())
        .store(handle.clone())
        .clock(Arc::new(FixedArchiveClock))
        .capability_policy(MemoryCapabilityPolicy::strict_profile())
        .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
        .audit_sink(Arc::new(NoopMemoryAuditSink))
        .build()
        .unwrap()
}

#[cfg(feature = "sqlite-store")]
#[test]
fn private_non_visual_archive_carries_transcript_blobs_and_excludes_open_turns() {
    let budget = desktop_budget();
    let (root, src_path) = temp_sqlite_path("archive-src");
    let src_cfg = sqlite_config(&src_path);
    let src_platform = support::open_store(src_cfg.clone()).unwrap();
    let src_handle = MemoryStoreHandle::from_nonproduction_store_platform(src_platform.clone());
    let src_runtime = archive_runtime(&src_handle);
    let key = conv_key("conv-archive");
    let settled_text = make_cjk_text(32 * 1024, "SETTLED");
    let open_text = make_cjk_text(32 * 1024, "OPEN");

    // Seed settled turn-1 with 32 KiB exclusive blob.
    let begin1 = src_platform
        .v32_begin_turn(
            SUBJECT,
            &BeginTurnIntent {
                key: key.clone(),
                turn_id: "turn-settled".to_string(),
                initial_items: vec![TranscriptItemInput::UserMessage {
                    text: settled_text.clone(),
                    attachments: Vec::new(),
                    steering: false,
                    observed_at: 6_000,
                    reply_to_item_id: None,
                    actor: None,
                    external_content: false,
                }],
                stale_open_turn_policy: StaleOpenTurnPolicy::Reject,
                parent_turn_id: None,
                supersedes_turn_id: None,
                actor: None,
                source: turn_source(),
                mounted_relationship_id: None,
                host_refs: Vec::new(),
                now_secs: 6_000,
            },
            &budget,
        )
        .unwrap();
    let settled_item_id = begin1.items[0].item_id.clone();
    let settled_blob_key = begin1.items[0].owned_blob_keys()[0].clone();
    src_platform
        .v32_finish_turn(
            SUBJECT,
            &FinishTurnIntent {
                key: key.clone(),
                turn_id: "turn-settled".to_string(),
                terminal_status: TurnTerminalStatus::Completed,
                execution_observation: None,
                learning_input: None,
                selection_receipt_id: None,
                now_secs: 6_001,
            },
            &budget,
        )
        .unwrap();

    // Seed open turn-2 with 32 KiB exclusive blob (must be excluded from archive!).
    src_platform
        .v32_begin_turn(
            SUBJECT,
            &BeginTurnIntent {
                key: key.clone(),
                turn_id: "turn-open".to_string(),
                initial_items: vec![TranscriptItemInput::UserMessage {
                    text: open_text,
                    attachments: Vec::new(),
                    steering: false,
                    observed_at: 6_005,
                    reply_to_item_id: None,
                    actor: None,
                    external_content: false,
                }],
                stale_open_turn_policy: StaleOpenTurnPolicy::Reject,
                parent_turn_id: None,
                supersedes_turn_id: None,
                actor: None,
                source: turn_source(),
                mounted_relationship_id: None,
                host_refs: Vec::new(),
                now_secs: 6_005,
            },
            &budget,
        )
        .unwrap();

    let scope = MemoryArchiveScope::subject(SPACE, SUBJECT).unwrap();

    // 1. Snapshot private non-visual archive carries settled turn + exclusive blob, excludes open turn.
    let private_export = export_memory_space(
        &src_handle,
        MemorySpaceExportRequest {
            scope: scope.clone(),
            private_material_policy: MemorySpacePrivateMaterialPolicy::IncludePrivate,
        },
    )
    .unwrap();
    let settled_turn_key = TranscriptTurnHeader::storage_key_for(&key, SUBJECT, "turn-settled");
    let open_turn_key = TranscriptTurnHeader::storage_key_for(&key, SUBJECT, "turn-open");
    assert_eq!(private_export.archive.root().blob_count, 1);
    assert_eq!(
        private_export.archive.root().blob_bytes,
        settled_text.len() as u64
    );
    assert!(private_export
        .archive
        .contains_json_address(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &settled_turn_key));
    assert!(!private_export
        .archive
        .contains_json_address(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &open_turn_key));
    assert!(private_export
        .archive
        .contains_json_namespace(CONVERSATION_META_NAMESPACE));

    // Import private snapshot archive into fresh SQLite store and hydrate settled blob.
    let dst_snap_path = root.join("dst-snap.sqlite3");
    let dst_snap_cfg = sqlite_config(&dst_snap_path);
    let dst_snap_platform = support::open_store(dst_snap_cfg.clone()).unwrap();
    let dst_snap_handle =
        MemoryStoreHandle::from_nonproduction_store_platform(dst_snap_platform.clone());
    let _dst_snap_rt = archive_runtime(&dst_snap_handle);
    import_memory_space(
        &dst_snap_handle,
        MemorySpaceImportRequest {
            scope: scope.clone(),
            expected_private_material_policy: MemorySpacePrivateMaterialPolicy::IncludePrivate,
            archive: private_export.archive,
        },
    )
    .unwrap();
    let hydrated = dst_snap_platform
        .v32_read_transcript_blob(
            SUBJECT,
            &ReadTranscriptBlobQuery {
                key: key.clone(),
                turn_id: "turn-settled".to_string(),
                item_id: settled_item_id.clone(),
                slot: TranscriptBlobSlot::TextBody,
                blob_key: settled_blob_key.clone(),
                view: TranscriptReplayView::HostUi,
                offset: 0,
                max_bytes: None,
            },
        )
        .unwrap();
    assert_eq!(hydrated.bytes, settled_text.as_bytes());
    assert!(dst_snap_platform
        .v32_read_turn_items_page(SUBJECT, &key, "turn-open", None, 10)
        .is_err());
    // Scrubbed conversation_meta must have active_turn_id == None and last_turn_seq == 1.
    let scrubbed_meta = dst_snap_platform
        .v32_update_conversation_meta(
            SUBJECT,
            &UpdateConversationMetaIntent {
                key: key.clone(),
                title: Some(Some("恢复后验证".to_string())),
                lifecycle: None,
                external_thread_id: None,
                now_secs: 6_200,
            },
            None,
        )
        .unwrap();
    assert!(scrubbed_meta.active_turn_id.is_none());
    assert_eq!(scrubbed_meta.last_turn_seq, 1);
    drop((_dst_snap_rt, dst_snap_handle, dst_snap_platform));
    let verify_snap = MemoryStoreHandle::verify_sqlite(&dst_snap_cfg).unwrap();
    assert!(
        verify_snap.is_valid(),
        "snapshot restored sqlite verify failed: {verify_snap:#?}"
    );

    // 2. Streaming SQLite private non-visual archive round-trip.
    let stream_file = root.join("private.bm");
    src_runtime
        .export_memory_space_stream(
            MemorySpaceExportRequest {
                scope: scope.clone(),
                private_material_policy: MemorySpacePrivateMaterialPolicy::IncludePrivate,
            },
            &stream_file,
            |_| ControlFlow::Continue(()),
        )
        .unwrap();
    let dst_stream_path = root.join("dst-stream.sqlite3");
    let dst_stream_cfg = sqlite_config(&dst_stream_path);
    let dst_stream_platform = support::open_store(dst_stream_cfg.clone()).unwrap();
    let dst_stream_handle =
        MemoryStoreHandle::from_nonproduction_store_platform(dst_stream_platform.clone());
    let dst_stream_rt = archive_runtime(&dst_stream_handle);
    dst_stream_rt
        .import_memory_space_stream(
            scope.clone(),
            MemorySpacePrivateMaterialPolicy::IncludePrivate,
            &stream_file,
            |_| ControlFlow::Continue(()),
        )
        .unwrap();
    let stream_hydrated = dst_stream_platform
        .v32_read_transcript_blob(
            SUBJECT,
            &ReadTranscriptBlobQuery {
                key: key.clone(),
                turn_id: "turn-settled".to_string(),
                item_id: settled_item_id,
                slot: TranscriptBlobSlot::TextBody,
                blob_key: settled_blob_key,
                view: TranscriptReplayView::HostUi,
                offset: 0,
                max_bytes: None,
            },
        )
        .unwrap();
    assert_eq!(stream_hydrated.bytes, settled_text.as_bytes());
    assert!(dst_stream_platform
        .v32_read_turn_items_page(SUBJECT, &key, "turn-open", None, 10)
        .is_err());
    let stream_meta = dst_stream_platform
        .v32_update_conversation_meta(
            SUBJECT,
            &UpdateConversationMetaIntent {
                key: key.clone(),
                title: Some(Some("流式恢复验证".to_string())),
                lifecycle: None,
                external_thread_id: None,
                now_secs: 6_201,
            },
            None,
        )
        .unwrap();
    assert!(stream_meta.active_turn_id.is_none());
    assert_eq!(stream_meta.last_turn_seq, 1);
    drop((dst_stream_rt, dst_stream_handle, dst_stream_platform));
    let verify_stream = MemoryStoreHandle::verify_sqlite(&dst_stream_cfg).unwrap();
    assert!(
        verify_stream.is_valid(),
        "stream restored sqlite verify failed: {verify_stream:#?}"
    );

    // 3. Public archive excludes all v32 JSON docs and all transcript blobs.
    let public_export = export_memory_space(
        &src_handle,
        MemorySpaceExportRequest {
            scope: scope.clone(),
            private_material_policy: MemorySpacePrivateMaterialPolicy::ExcludePrivate,
        },
    )
    .unwrap();
    assert_eq!(public_export.archive.root().blob_count, 0);
    assert!(!public_export
        .archive
        .contains_json_namespace(CONVERSATION_META_NAMESPACE));
    assert!(!public_export
        .archive
        .contains_json_namespace(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE));
    assert!(!public_export
        .archive
        .contains_json_namespace(CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE));
    let pub_stream = root.join("public.bm");
    src_runtime
        .export_memory_space_stream(
            MemorySpaceExportRequest {
                scope,
                private_material_policy: MemorySpacePrivateMaterialPolicy::ExcludePrivate,
            },
            &pub_stream,
            |_| ControlFlow::Continue(()),
        )
        .unwrap();

    drop((src_runtime, src_handle, src_platform));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn v32_rejects_all_seven_retired_legacy_namespaces_on_in_memory_and_sqlite() {
    use bm_core::agent::{ActiveWorkKind, ActiveWorkRecord, ForegroundWorkStatus};
    use bm_core::memory::{TurnContinuityEvidence, TurnLedger, TurnLedgerStatus};
    use bm_core::platform::Platform;
    use bm_core::task::{TaskItem, TaskStatus};
    use bm_sdk::nonproduction_replay_harness::{ReplayGovernedBatch, ReplayGovernedMutation};

    const RETIRED: [&str; 7] = [
        "session",
        "session_summary",
        "turn_ledger",
        "turn_continuity_evidence",
        "active_work",
        "task",
        "conversation_transcript_alias",
    ];

    let profile = ProfileId::native_dev_full().expect("native dev-full profile");
    let assert_platform_rejects = |platform: &StorePlatform, label: &str| {
        let base_snapshot = platform.export_store_snapshot().unwrap();
        for ns in RETIRED {
            let batch = ReplayGovernedBatch {
                transaction_id: format!("reject-legacy-{label}-{ns}"),
                operation: format!("reject_legacy_{ns}"),
                scope: StoreEventScope::new("agent-a", "owner-a", CHANNEL, "chat-a")
                    .with_memory_space(SPACE)
                    .with_subject(SUBJECT),
                mutations: vec![ReplayGovernedMutation::PutJson {
                    namespace: ns.to_string(),
                    key: "probe".to_string(),
                    value: serde_json::json!({"retired": true}),
                }],
            };
            let err = platform
                .commit_governed_batch_for_nonproduction_harness(batch, &[])
                .expect_err(&format!("{label} must reject retired namespace {ns}"));
            let msg = err.to_string();
            assert!(
                msg.contains("forbidden") || msg.contains("unregistered"),
                "unexpected {label} write error for {ns}: {msg}"
            );

            let mut tampered = base_snapshot.clone();
            tampered
                .json
                .entry(ns.to_string())
                .or_default()
                .insert("probe".to_string(), serde_json::json!({"retired": true}));
            let import_err = platform
                .import_store_snapshot(&tampered)
                .expect_err(&format!(
                    "{label} import must reject retired namespace {ns}"
                ));
            let import_msg = import_err.to_string();
            assert!(
                import_msg.contains("forbidden") || import_msg.contains("unregistered"),
                "unexpected {label} import error for {ns}: {import_msg}"
            );
        }
    };

    // 1. InMemory backend rejects all 7 retired namespaces on governed writes and snapshot import.
    let mem_platform =
        support::open_store_in_memory(StoreBackendConfig::in_memory(profile).unwrap()).unwrap();
    assert_platform_rejects(&mem_platform, "in_memory");

    // 2. Retired trait mutators fail closed on StorePlatform.
    assert!(mem_platform
        .session_store()
        .append("chat-a", "user", "hi")
        .is_err());
    assert!(mem_platform
        .session_summary_store()
        .set("chat-a", "legacy summary")
        .is_err());
    assert!(mem_platform
        .turn_ledger_store()
        .set(
            "chat-a",
            &TurnLedger {
                req_id: "req-1".into(),
                status: TurnLedgerStatus::Answered,
                ..TurnLedger::default()
            }
        )
        .is_err());
    assert!(mem_platform
        .active_work_store()
        .set(
            "chat-a",
            &ActiveWorkRecord {
                kind: ActiveWorkKind::TaskExecution,
                title: "legacy".into(),
                status: ForegroundWorkStatus::Running,
                continuity_open: true,
                blocks_background_llm: true,
                progress_summary: "step".into(),
                blocker: String::new(),
                next_action: String::new(),
                recent_outcome: String::new(),
                active_artifact_refs: Vec::new(),
                updated_at: 100,
            }
        )
        .is_err());
    assert!(mem_platform
        .turn_continuity_evidence_store()
        .append("chat-a", &TurnContinuityEvidence::default())
        .is_err());
    assert!(mem_platform
        .task_store()
        .upsert(&TaskItem {
            id: "t1".into(),
            channel: "cli".into(),
            chat_id: "chat-a".into(),
            title: "legacy task".into(),
            status: TaskStatus::Open,
            ..TaskItem::default()
        })
        .is_err());

    // 3. SQLite backend rejects all 7 retired namespaces on governed writes and snapshot import.
    #[cfg(feature = "sqlite-store")]
    {
        let root = std::env::temp_dir().join(format!(
            "bm-u3c-forbidden-legacy-sqlite-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let db = root.join("store.sqlite3");
        let sqlite_cfg = StoreBackendConfig::sqlite(&db, profile).unwrap();
        let sqlite_platform = support::open_store(sqlite_cfg).unwrap();
        assert_platform_rejects(&sqlite_platform, "sqlite");
        drop(sqlite_platform);
        let _ = std::fs::remove_dir_all(&root);
    }
}
