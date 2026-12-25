use super::*;
use bm_core::memory::{MemoryMutationOperationIdentity, MemoryMutationOperationKind, TurnLedger};

fn v32_source() -> MemoryTurnSource {
    MemoryTurnSource {
        ingress: IngressKind::User,
        channel: "chat".into(),
        provider: None,
        protocol: MemoryTurnProtocol::OllamaChat,
        endpoint: None,
        model_alias: None,
        model_resolved: None,
        request_id: None,
        client_conversation_hint: None,
    }
}

#[test]
fn v32_60_item_turn_packs_chunks_isolates_open_and_auto_interrupts_on_crash() {
    let flash = Arc::new(Flash::default());
    let fw = Arc::new(Firmware::default());
    let rt = runtime(flash.clone(), fw.clone());
    let key = ConversationKey::new(rt.memory_space_id(), "chat", "v32-esp").unwrap();

    let created = rt
        .create_conversation(CreateConversationIntent {
            key: key.clone(),
            title: Some("ESP Unified Thread".into()),
            external_thread_id: Some("thread-1".into()),
            now_secs: 1_800_000_010,
        })
        .unwrap();
    assert_eq!(created.title.as_deref(), Some("ESP Unified Thread"));

    let updated = rt
        .update_conversation_meta(UpdateConversationMetaIntent {
            key: key.clone(),
            title: Some(Some("ESP Renamed".into())),
            lifecycle: None,
            external_thread_id: None,
            now_secs: 1_800_000_011,
        })
        .unwrap();
    assert_eq!(updated.title.as_deref(), Some("ESP Renamed"));

    let begin = rt
        .begin_turn(BeginTurnIntent {
            key: key.clone(),
            turn_id: "turn-60".into(),
            parent_turn_id: None,
            supersedes_turn_id: None,
            stale_open_turn_policy: StaleOpenTurnPolicy::Reject,
            initial_items: vec![TranscriptItemInput::UserMessage {
                text: "run 28 tool steps".into(),
                attachments: Vec::new(),
                steering: false,
                observed_at: 1_800_000_012,
                reply_to_item_id: None,
                actor: None,
                external_content: false,
            }],
            source: v32_source(),
            actor: None,
            mounted_relationship_id: None,
            host_refs: Vec::new(),
            now_secs: 1_800_000_012,
        })
        .unwrap();
    assert_eq!(begin.header.turn_phase, TurnPhase::Open);
    assert_eq!(begin.header.item_count, 1);

    // Open turn is invisible to export_transcript & compact_conversation, visible to HostUi timeline.
    let open_export = rt
        .export_transcript(MemoryTranscriptExportRequest {
            memory_space_id: rt.memory_space_id().into(),
            channel_id: "chat".into(),
            conversation_id: "v32-esp".into(),
            limit: 16,
            cursor: None,
        })
        .unwrap();
    assert!(open_export.slice.turns.is_empty());

    let compact_err = rt
        .compact_conversation(MemoryConversationCompactionRequest {
            key: key.clone(),
            through_sequence: 1,
            operation: MemoryMutationOperationIdentity::new(
                "compact-open",
                rt.memory_space_id(),
                rt.subject_id(),
                rt.scoped_runtime().actor_subject_id.as_str(),
                MemoryMutationOperationKind::ConversationCompaction,
            )
            .unwrap(),
            request_governance: false,
        })
        .unwrap_err();
    assert_eq!(compact_err.stage(), "conversation_compaction");

    let host_timeline = rt
        .query_transcript_timeline(MemoryTranscriptTimelineRequest {
            channel_id: "chat".into(),
            conversation_id: "v32-esp".into(),
            anchor: TranscriptTimelineAnchor::Latest,
            limit: 4,
            cursor: None,
            view: TranscriptReplayView::HostUi,
        })
        .unwrap();
    assert_eq!(host_timeline.page.turns.len(), 1);

    // Append 59 more items (total 60 items) in profile-bounded batches (max 4 items/batch on EspEmbeddedSdk).
    for step in 0..28u32 {
        let call_id = format!("call-{step:02}");
        let res = rt
            .append_turn_items(AppendTurnItemsIntent {
                key: key.clone(),
                turn_id: "turn-60".into(),
                append_op_id: format!("op-{step:02}"),
                items: vec![
                    TranscriptItemInput::ToolCall {
                        call_id: call_id.clone(),
                        tool_name: "read_sensor".into(),
                        arguments_json: format!("{{\"idx\":{step}}}"),
                        risk_level: None,
                        observed_at: 1_800_000_020 + u64::from(step),
                        reply_to_item_id: None,
                        actor: None,
                    },
                    TranscriptItemInput::ToolResult {
                        call_id: call_id.clone(),
                        tool_name: "read_sensor".into(),
                        outcome: ToolResultOutcome::Succeeded,
                        summary: format!("sensor {step} ok"),
                        output: format!("value={step}"),
                        exit_code: Some(0),
                        duration_ms: None,
                        external_content: false,
                        external_spill_hint: None,
                        observed_at: 1_800_000_020 + u64::from(step),
                        reply_to_item_id: None,
                        actor: None,
                    },
                ],
                perception_source_uses: Vec::new(),
                external_content_manifest: None,
                now_secs: 1_800_000_020 + u64::from(step),
            })
            .unwrap();
        assert_eq!(res.items.len(), 2);
    }

    // Duplicate ToolResult with identical digest is skipped idempotently; mismatched digest conflicts.
    let dup = rt
        .append_turn_items(AppendTurnItemsIntent {
            key: key.clone(),
            turn_id: "turn-60".into(),
            append_op_id: "op-dup-res".into(),
            items: vec![TranscriptItemInput::ToolResult {
                call_id: "call-00".into(),
                tool_name: "read_sensor".into(),
                outcome: ToolResultOutcome::Succeeded,
                summary: "sensor 0 ok".into(),
                output: "value=0".into(),
                exit_code: Some(0),
                duration_ms: None,
                external_content: false,
                external_spill_hint: None,
                observed_at: 1_800_000_060,
                reply_to_item_id: None,
                actor: None,
            }],
            perception_source_uses: Vec::new(),
            external_content_manifest: None,
            now_secs: 1_800_000_060,
        })
        .unwrap();
    assert_eq!(dup.skipped_duplicate_tool_results, 1);

    let conflict = rt.append_turn_items(AppendTurnItemsIntent {
        key: key.clone(),
        turn_id: "turn-60".into(),
        append_op_id: "op-conflict-res".into(),
        items: vec![TranscriptItemInput::ToolResult {
            call_id: "call-00".into(),
            tool_name: "read_sensor".into(),
            outcome: ToolResultOutcome::Succeeded,
            summary: "tampered".into(),
            output: "tampered-output".into(),
            exit_code: Some(0),
            duration_ms: None,
            external_content: false,
            external_spill_hint: None,
            observed_at: 1_800_000_061,
            reply_to_item_id: None,
            actor: None,
        }],
        perception_source_uses: Vec::new(),
        external_content_manifest: None,
        now_secs: 1_800_000_061,
    });
    assert!(conflict.is_err());

    // Final 3 items (SystemEvent + WorkMilestone + AssistantMessage with CoT <think> stripped) -> total 60 items!
    let max_batch = rt
        .runtime_budget()
        .transcript_governance_budget
        .max_items_per_append_batch
        .max(1);
    let final_items = vec![
        TranscriptItemInput::SystemEvent {
            event_kind: "loop_done".into(),
            summary: "all 28 sensors read".into(),
            external_content: false,
            observed_at: 1_800_000_070,
            reply_to_item_id: None,
            actor: None,
        },
        TranscriptItemInput::WorkMilestone {
            run_id: "run-1".into(),
            phase: WorkMilestonePhase::Completed,
            title: "Sensor sweep".into(),
            summary: "Completed 28 readings".into(),
            artifact_ids: Vec::new(),
            observed_at: 1_800_000_071,
            reply_to_item_id: None,
            actor: None,
        },
        TranscriptItemInput::AssistantMessage {
            text: "<think>secret chain of thought</think>All 28 sensors nominal.".into(),
            attachments: Vec::new(),
            settlement: AssistantMessageSettlement::Complete,
            observed_at: 1_800_000_072,
            reply_to_item_id: None,
            actor: None,
            external_content: false,
        },
    ];
    for (part, chunk) in final_items.chunks(max_batch).enumerate() {
        rt.append_turn_items(AppendTurnItemsIntent {
            key: key.clone(),
            turn_id: "turn-60".into(),
            append_op_id: format!("op-final-items-{part}"),
            items: chunk.to_vec(),
            perception_source_uses: Vec::new(),
            external_content_manifest: None,
            now_secs: 1_800_000_072,
        })
        .unwrap();
    }

    let obs = TurnExecutionObservation {
        key: key.clone(),
        mounted_subject_id: rt.subject_id().into(),
        relationship_id: None,
        turn_id: "turn-60".into(),
        turn_seq: 1,
        observed_at: 1_800_000_073,
        ledger: Box::new(TurnLedger::default()),
    };
    let finished = rt
        .finish_turn(
            FinishTurnIntent {
                key: key.clone(),
                turn_id: "turn-60".into(),
                terminal_status: TurnTerminalStatus::Completed,
                execution_observation: Some(Box::new(obs)),
                learning_input: None,
                selection_receipt_id: None,
                now_secs: 1_800_000_073,
            },
            None,
        )
        .unwrap();
    assert!(finished.permits_post_turn_learning);
    assert_eq!(finished.header.item_count, 60);
    assert!(!flash.contains("secret chain of thought"));

    // Paginate all 60 items via read_turn_items_page.
    let mut cursor = None;
    let mut total_items = 0usize;
    let mut saw_clean_assistant = false;
    loop {
        let page = rt
            .read_turn_items_page(
                &key,
                "turn-60",
                cursor.as_ref(),
                4,
                TranscriptReplayView::HostUi,
            )
            .unwrap();
        for item in &page.items_page.items {
            total_items += 1;
            if let TranscriptItemPayload::AssistantMessage(body) = &item.payload {
                assert_eq!(body.text.preview_str(), "All 28 sensors nominal.");
                saw_clean_assistant = true;
            }
        }
        if !page.items_page.has_more {
            break;
        }
        cursor = page.items_page.next_item_cursor;
    }
    assert_eq!(total_items, 60);
    assert!(saw_clean_assistant);

    let obs_view = rt
        .query_turn_execution_observations(&TurnExecutionObservationQuery::ByConversation {
            key: key.clone(),
            limit: 4,
        })
        .unwrap();
    assert_eq!(obs_view.observations.len(), 1);
    assert_eq!(obs_view.observations[0].turn_id, "turn-60");

    // Blob plane is unavailable on ESP.
    let blob_err = rt
        .read_transcript_blob(&ReadTranscriptBlobQuery {
            key: key.clone(),
            turn_id: "turn-60".into(),
            item_id: "item-0".into(),
            slot: TranscriptBlobSlot::ToolOutput,
            blob_key: "none".into(),
            view: TranscriptReplayView::HostUi,
            offset: 0,
            max_bytes: None,
        })
        .unwrap_err();
    assert_eq!(blob_err.stage(), "read_transcript_blob");

    // Crash recovery: open turn with dangling ToolCall -> AutoInterrupt settles it with synthetic ToolResult.
    rt.begin_turn(BeginTurnIntent {
        key: key.clone(),
        turn_id: "turn-crash".into(),
        parent_turn_id: None,
        supersedes_turn_id: None,
        stale_open_turn_policy: StaleOpenTurnPolicy::Reject,
        initial_items: vec![
            TranscriptItemInput::UserMessage {
                text: "trigger tool".into(),
                attachments: Vec::new(),
                steering: false,
                observed_at: 1_800_000_080,
                reply_to_item_id: None,
                actor: None,
                external_content: false,
            },
            TranscriptItemInput::ToolCall {
                call_id: "orphan-call".into(),
                tool_name: "motor_move".into(),
                arguments_json: "{}".into(),
                risk_level: None,
                observed_at: 1_800_000_081,
                reply_to_item_id: None,
                actor: None,
            },
        ],
        source: v32_source(),
        actor: None,
        mounted_relationship_id: None,
        host_refs: Vec::new(),
        now_secs: 1_800_000_081,
    })
    .unwrap();

    let next_turn = rt
        .begin_turn(BeginTurnIntent {
            key: key.clone(),
            turn_id: "turn-after-crash".into(),
            parent_turn_id: None,
            supersedes_turn_id: None,
            stale_open_turn_policy: StaleOpenTurnPolicy::AutoInterrupt,
            initial_items: vec![TranscriptItemInput::UserMessage {
                text: "are you back?".into(),
                attachments: Vec::new(),
                steering: false,
                observed_at: 1_800_000_090,
                reply_to_item_id: None,
                actor: None,
                external_content: false,
            }],
            source: v32_source(),
            actor: None,
            mounted_relationship_id: None,
            host_refs: Vec::new(),
            now_secs: 1_800_000_090,
        })
        .unwrap();
    assert_eq!(
        next_turn.auto_interrupted_turn_id.as_deref(),
        Some("turn-crash")
    );
    let mut crash_cursor = None;
    let mut crashed_items = Vec::new();
    let crashed_header = loop {
        let page = rt
            .read_turn_items_page(
                &key,
                "turn-crash",
                crash_cursor.as_ref(),
                4,
                TranscriptReplayView::HostUi,
            )
            .unwrap();
        crashed_items.extend(page.items_page.items);
        if !page.items_page.has_more {
            break page.header;
        }
        crash_cursor = page.items_page.next_item_cursor;
    };
    assert_eq!(
        crashed_header.turn_phase,
        TurnPhase::Settled(TurnTerminalStatus::InterruptedByCrash)
    );
    assert!(!crashed_header.permits_post_turn_learning());
    assert!(crashed_items.iter().any(|i| {
        i.synthetic
            && matches!(
                &i.payload,
                TranscriptItemPayload::ToolResult(b)
                    if b.call_id == "orphan-call"
                        && b.outcome == ToolResultOutcome::InterruptedOrOrphaned
            )
    }));
}

#[test]
fn v32_large_turn_paginates_intra_turn_export_and_reclaims_chunks_in_bounded_steps() {
    let flash = Arc::new(Flash::default());
    let fw = Arc::new(Firmware::default());
    let rt = runtime(flash.clone(), fw.clone());
    let key = ConversationKey::new(rt.memory_space_id(), "chat", "v32-export").unwrap();

    rt.begin_turn(BeginTurnIntent {
        key: key.clone(),
        turn_id: "turn-big".into(),
        parent_turn_id: None,
        supersedes_turn_id: None,
        stale_open_turn_policy: StaleOpenTurnPolicy::Reject,
        initial_items: vec![TranscriptItemInput::UserMessage {
            text: format!("big-user-prompt-{}", "u".repeat(900)),
            attachments: Vec::new(),
            steering: false,
            observed_at: 1_800_000_100,
            reply_to_item_id: None,
            actor: None,
            external_content: false,
        }],
        source: v32_source(),
        actor: None,
        mounted_relationship_id: None,
        host_refs: Vec::new(),
        now_secs: 1_800_000_100,
    })
    .unwrap();

    // Add 20 ~950-byte assistant replies -> ~20 KiB total across >= 6 `tx_item` 3.5 KiB chunks!
    for idx in 0..20u32 {
        rt.append_turn_items(AppendTurnItemsIntent {
            key: key.clone(),
            turn_id: "turn-big".into(),
            append_op_id: format!("chunk-msg-{idx:02}"),
            items: vec![TranscriptItemInput::AssistantMessage {
                text: format!("reply-{idx:02}-{}", "a".repeat(900)),
                attachments: Vec::new(),
                settlement: AssistantMessageSettlement::Complete,
                observed_at: 1_800_000_101 + u64::from(idx),
                reply_to_item_id: None,
                actor: None,
                external_content: false,
            }],
            perception_source_uses: Vec::new(),
            external_content_manifest: None,
            now_secs: 1_800_000_101 + u64::from(idx),
        })
        .unwrap();
    }
    rt.finish_turn(
        FinishTurnIntent {
            key: key.clone(),
            turn_id: "turn-big".into(),
            terminal_status: TurnTerminalStatus::Completed,
            execution_observation: None,
            learning_input: None,
            selection_receipt_id: None,
            now_secs: 1_800_000_130,
        },
        None,
    )
    .unwrap();

    // Constrain firmware heap so read_output_budget() is ~10 KiB -> forces intra-turn `item_position` paging.
    fw.heap.store(56 * 1024, SeqCst);
    fw.largest.store(12 * 1024, SeqCst);
    rt.refresh_runtime_resource_snapshot().unwrap();

    let mut cursor = None;
    let mut pages = 0usize;
    let mut exported_assistants = Vec::new();
    let mut exported_users = 0usize;
    loop {
        let rep = rt
            .export_transcript(MemoryTranscriptExportRequest {
                memory_space_id: rt.memory_space_id().into(),
                channel_id: "chat".into(),
                conversation_id: "v32-export".into(),
                limit: 8,
                cursor,
            })
            .unwrap();
        pages += 1;
        for turn in &rep.slice.turns {
            exported_users += turn.input_messages.len();
            for m in &turn.assistant_messages {
                if let Some(text) = &m.message.content {
                    exported_assistants.push(text[..8].to_owned());
                }
            }
        }
        if !rep.has_more {
            break;
        }
        cursor = rep.next_cursor;
    }
    assert!(
        pages >= 2,
        "expected multi-page intra-turn export, got {pages}"
    );
    assert_eq!(exported_users, 1);
    let expected: Vec<String> = (0..20).map(|i| format!("reply-{i:02}")).collect();
    assert_eq!(exported_assistants, expected);

    // Restore normal heap and verify chunk-level tx_reclaim (max 4 chunks/step) clears all chunks.
    fw.heap.store(224 * 1024, SeqCst);
    fw.largest.store(128 * 1024, SeqCst);
    rt.refresh_runtime_resource_snapshot().unwrap();

    let del = rt
        .request_transcript_lifecycle(MemoryTranscriptLifecycleRequest {
            memory_space_id: rt.memory_space_id().into(),
            channel_id: "chat".into(),
            conversation_id: "v32-export".into(),
            turn_id: Some("turn-big".into()),
            transition: TranscriptLifecycleTransition::DeleteRaw,
            reason: "test chunk reclaim".into(),
        })
        .unwrap();
    assert_eq!(del.transcript.affected_turns, 1);
    // Drive chunk-level reclaim steps via run_retention_compaction (each step erases <= 4 chunks).
    for _ in 0..8 {
        rt.run_retention_compaction(MemoryRetentionCompactionRequest {
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
        })
        .unwrap();
    }
    rt.verify_transcript_raw_deleted(&key, "turn-big").unwrap();
}

#[test]
fn esp_input_filtering_matches_host_for_rejected_and_empty_incomplete_turns() {
    let flash = Arc::new(Flash::default());
    let fw = Arc::new(Firmware::default());
    let rt = runtime(flash, fw);

    let mut rejected = turn(&rt, "filter-parity", 1);
    rejected.turn.delivery_status = MemoryTurnDeliveryStatus::RejectedByPolicy;
    rejected.turn.assistant_messages.clear();
    let rep = rt
        .commit_transcript(MemoryTranscriptCommitRequest {
            turn: rejected.turn,
            host_refs: Vec::new(),
        })
        .unwrap();
    assert!(!rep.session_commit.committed);
    assert!(!rep.transcript_commit.unwrap().committed);

    let mut incomplete = turn(&rt, "filter-parity", 2);
    incomplete.turn.delivery_status = MemoryTurnDeliveryStatus::IncompleteStream;
    incomplete.turn.assistant_messages.clear();
    let rep2 = rt
        .commit_transcript(MemoryTranscriptCommitRequest {
            turn: incomplete.turn,
            host_refs: Vec::new(),
        })
        .unwrap();
    assert!(!rep2.session_commit.committed);
    assert!(!rep2.transcript_commit.unwrap().committed);
}

#[test]
fn v32_esp_lifecycle_preserves_header_fields_masks_plaintext_and_withdraws_swc() {
    let flash = Arc::new(Flash::default());
    let fw = Arc::new(Firmware::default());
    let rt = runtime(flash, fw);
    let key = ConversationKey::new(rt.memory_space_id(), "chat", "esp-mask-preserve").unwrap();

    rt.begin_turn(BeginTurnIntent {
        key: key.clone(),
        turn_id: "turn-root".into(),
        parent_turn_id: Some("parent-0".into()),
        supersedes_turn_id: None,
        stale_open_turn_policy: StaleOpenTurnPolicy::Reject,
        initial_items: vec![
            TranscriptItemInput::UserMessage {
                text: "TOP-SECRET-ESP-TOKEN please remember".into(),
                attachments: Vec::new(),
                steering: false,
                observed_at: 1_800_000_100,
                reply_to_item_id: None,
                actor: None,
                external_content: false,
            },
            TranscriptItemInput::AssistantMessage {
                text: "Acknowledged secret token".into(),
                attachments: Vec::new(),
                settlement: AssistantMessageSettlement::Complete,
                observed_at: 1_800_000_101,
                reply_to_item_id: None,
                actor: None,
                external_content: false,
            },
        ],
        source: v32_source(),
        actor: None,
        mounted_relationship_id: None,
        host_refs: Vec::new(),
        now_secs: 1_800_000_100,
    })
    .unwrap();
    let fin = rt
        .finish_turn(
            FinishTurnIntent {
                key: key.clone(),
                turn_id: "turn-root".into(),
                terminal_status: TurnTerminalStatus::Completed,
                execution_observation: Some(Box::new(TurnExecutionObservation {
                    key: key.clone(),
                    mounted_subject_id: rt.subject_id().to_owned(),
                    turn_id: "turn-root".into(),
                    turn_seq: 1,
                    observed_at: 1_800_000_101,
                    relationship_id: None,
                    ledger: Box::new(TurnLedger {
                        req_id: "req-esp-mask".into(),
                        reason: "mask_test".into(),
                        user_preview: "mask".into(),
                        reply_preview: "ok".into(),
                        status: bm_core::memory::TurnLedgerStatus::Answered,
                        updated_at_ms: 1_800_000_101_000,
                        ..TurnLedger::default()
                    }),
                })),
                learning_input: None,
                selection_receipt_id: Some("receipt-esp-1".into()),
                now_secs: 1_800_000_101,
            },
            None,
        )
        .unwrap();
    assert!(fin.permits_post_turn_learning);

    // Mask the turn: v32 header fields MUST survive, plaintext MUST NOT leak to ModelContext/export.
    rt.transition_transcript_lifecycle(
        &key,
        &TranscriptLifecycleGranularity::Turn {
            turn_id: "turn-root".into(),
        },
        TranscriptLifecycleTransition::Mask,
    )
    .unwrap();

    let host_view = rt
        .read_turn_items_page(&key, "turn-root", None, 8, TranscriptReplayView::HostUi)
        .unwrap();
    assert_eq!(host_view.header.parent_turn_id.as_deref(), Some("parent-0"));
    assert_eq!(
        host_view.header.selection_receipt_id.as_deref(),
        Some("receipt-esp-1")
    );
    assert!(host_view.header.execution_observation.is_some());
    for item in &host_view.items_page.items {
        if let TranscriptItemPayload::UserMessage(b) = &item.payload {
            assert!(!b.text.preview_str().contains("TOP-SECRET-ESP-TOKEN"));
        }
    }

    let model_view = rt
        .read_turn_items_page(
            &key,
            "turn-root",
            None,
            8,
            TranscriptReplayView::ModelContext,
        )
        .unwrap();
    assert!(model_view.items_page.items.is_empty());
    assert!(model_view.header.execution_observation.is_none());
    assert!(model_view.header.selection_receipt_id.is_none());

    let exported = rt
        .export_transcript(MemoryTranscriptExportRequest {
            memory_space_id: rt.memory_space_id().into(),
            channel_id: "chat".into(),
            conversation_id: "esp-mask-preserve".into(),
            limit: 8,
            cursor: None,
        })
        .unwrap();
    let exported_json = serde_json::to_string(&exported.slice).unwrap();
    assert!(!exported_json.contains("TOP-SECRET-ESP-TOKEN"));
}

#[test]
fn v32_esp_finish_turn_supersedes_old_turn_blocks_restore_and_enforces_durable_space() {
    let flash = Arc::new(Flash::default());
    let fw = Arc::new(Firmware::default());
    let rt = runtime(flash, fw);
    let key = ConversationKey::new(rt.memory_space_id(), "chat", "esp-supersede").unwrap();

    let op_create = MemoryMutationOperationIdentity::new(
        "esp-op-create-1",
        rt.memory_space_id(),
        rt.subject_id(),
        rt.scoped_runtime().actor_subject_id.as_str(),
        MemoryMutationOperationKind::CreateConversation,
    )
    .unwrap();
    let c1 = rt
        .create_conversation_durable(
            CreateConversationIntent {
                key: key.clone(),
                title: Some("Durable Conv".into()),
                external_thread_id: None,
                now_secs: 1_800_000_200,
            },
            op_create.clone(),
        )
        .unwrap();
    assert!(!c1.replayed);
    let c2 = rt
        .create_conversation_durable(
            CreateConversationIntent {
                key: key.clone(),
                title: Some("Durable Conv".into()),
                external_thread_id: None,
                now_secs: 1_800_000_200,
            },
            op_create,
        )
        .unwrap();
    assert!(c2.replayed);
    assert_eq!(c1.receipt.intent_digest, c2.receipt.intent_digest);
    assert_eq!(c1.receipt.transaction_id, c2.receipt.transaction_id);
    assert_eq!(
        rt.read_conversation_meta(&key)
            .unwrap()
            .unwrap()
            .title
            .as_deref(),
        Some("Durable Conv")
    );

    // Cross-space durable call MUST be denied before touching receipts.
    let foreign_key = ConversationKey::new("foreign-space", "chat", "esp-supersede").unwrap();
    let op_foreign = MemoryMutationOperationIdentity::new(
        "esp-op-foreign-1",
        rt.memory_space_id(),
        rt.subject_id(),
        rt.scoped_runtime().actor_subject_id.as_str(),
        MemoryMutationOperationKind::CreateConversation,
    )
    .unwrap();
    assert!(rt
        .create_conversation_durable(
            CreateConversationIntent {
                key: foreign_key,
                title: Some("Forbidden".into()),
                external_thread_id: None,
                now_secs: 1_800_000_201,
            },
            op_foreign,
        )
        .is_err());

    // Settle turn-1, then supersede with turn-2.
    rt.finalize_unified_turn(
        BeginTurnIntent {
            key: key.clone(),
            turn_id: "turn-1".into(),
            parent_turn_id: None,
            supersedes_turn_id: None,
            stale_open_turn_policy: StaleOpenTurnPolicy::Reject,
            initial_items: vec![
                TranscriptItemInput::UserMessage {
                    text: "draft prompt".into(),
                    attachments: Vec::new(),
                    steering: false,
                    observed_at: 1_800_000_210,
                    reply_to_item_id: None,
                    actor: None,
                    external_content: false,
                },
                TranscriptItemInput::AssistantMessage {
                    text: "<think>hidden</think>draft answer".into(),
                    attachments: Vec::new(),
                    settlement: AssistantMessageSettlement::Complete,
                    observed_at: 1_800_000_211,
                    reply_to_item_id: None,
                    actor: None,
                    external_content: false,
                },
            ],
            source: v32_source(),
            actor: None,
            mounted_relationship_id: None,
            host_refs: Vec::new(),
            now_secs: 1_800_000_210,
        },
        Vec::new(),
        TurnTerminalStatus::Completed,
        None,
        None,
        None,
    )
    .unwrap();

    rt.finalize_unified_turn(
        BeginTurnIntent {
            key: key.clone(),
            turn_id: "turn-2".into(),
            parent_turn_id: None,
            supersedes_turn_id: Some("turn-1".into()),
            stale_open_turn_policy: StaleOpenTurnPolicy::Reject,
            initial_items: vec![
                TranscriptItemInput::UserMessage {
                    text: "regenerated prompt".into(),
                    attachments: Vec::new(),
                    steering: false,
                    observed_at: 1_800_000_220,
                    reply_to_item_id: None,
                    actor: None,
                    external_content: false,
                },
                TranscriptItemInput::AssistantMessage {
                    text: "regenerated answer".into(),
                    attachments: Vec::new(),
                    settlement: AssistantMessageSettlement::Complete,
                    observed_at: 1_800_000_221,
                    reply_to_item_id: None,
                    actor: None,
                    external_content: false,
                },
            ],
            source: v32_source(),
            actor: None,
            mounted_relationship_id: None,
            host_refs: Vec::new(),
            now_secs: 1_800_000_220,
        },
        Vec::new(),
        TurnTerminalStatus::Completed,
        None,
        None,
        None,
    )
    .unwrap();

    let t1_model = rt
        .read_turn_items_page(&key, "turn-1", None, 8, TranscriptReplayView::ModelContext)
        .unwrap();
    assert_eq!(
        t1_model.header.lifecycle_state,
        TranscriptLifecycleState::Superseded
    );
    assert!(t1_model.items_page.items.is_empty());

    // Superseded turn MUST NOT be restorable.
    assert!(rt
        .transition_transcript_lifecycle(
            &key,
            &TranscriptLifecycleGranularity::Turn {
                turn_id: "turn-1".into(),
            },
            TranscriptLifecycleTransition::Restore,
        )
        .is_err());
}

#[test]
fn v32_esp_assistant_message_attachments_round_trip_and_clear_on_mask() {
    use bm_sdk::{TranscriptAttachmentKind, TranscriptAttachmentRef, TranscriptAttachmentStorage};

    let flash = Arc::new(Flash::default());
    let fw = Arc::new(Firmware::default());
    let rt = runtime(flash, fw);
    let key = ConversationKey::new(rt.memory_space_id(), "chat", "esp-asst-att").unwrap();
    let att = TranscriptAttachmentRef {
        attachment_id: "esp-img-1".into(),
        kind: TranscriptAttachmentKind::Image,
        mime_type: "image/webp".into(),
        filename: Some("snap.webp".into()),
        byte_len: 512,
        sha256: "d".repeat(64),
        caption_or_transcript_hint: Some("camera snapshot".into()),
        storage: TranscriptAttachmentStorage::ExternalHostOpaque {
            ref_id: "esp-host-9".into(),
        },
    };

    rt.finalize_unified_turn(
        BeginTurnIntent {
            key: key.clone(),
            turn_id: "turn-asst-att".into(),
            parent_turn_id: None,
            supersedes_turn_id: None,
            stale_open_turn_policy: StaleOpenTurnPolicy::Reject,
            initial_items: vec![
                TranscriptItemInput::UserMessage {
                    text: "capture snapshot".into(),
                    attachments: Vec::new(),
                    steering: false,
                    observed_at: 1_800_000_300,
                    reply_to_item_id: None,
                    actor: None,
                    external_content: false,
                },
                TranscriptItemInput::AssistantMessage {
                    text: "Snapshot ready.".into(),
                    attachments: vec![att.clone()],
                    settlement: AssistantMessageSettlement::Complete,
                    observed_at: 1_800_000_301,
                    reply_to_item_id: None,
                    actor: None,
                    external_content: false,
                },
            ],
            source: v32_source(),
            actor: None,
            mounted_relationship_id: None,
            host_refs: Vec::new(),
            now_secs: 1_800_000_300,
        },
        Vec::new(),
        TurnTerminalStatus::Completed,
        None,
        None,
        None,
    )
    .unwrap();

    let view = rt
        .read_turn_items_page(&key, "turn-asst-att", None, 8, TranscriptReplayView::HostUi)
        .unwrap();
    match &view.items_page.items[1].payload {
        TranscriptItemPayload::AssistantMessage(body) => {
            assert_eq!(body.attachments, vec![att]);
        }
        other => panic!("expected AssistantMessage, got {other:?}"),
    }

    rt.transition_transcript_lifecycle(
        &key,
        &TranscriptLifecycleGranularity::Turn {
            turn_id: "turn-asst-att".into(),
        },
        TranscriptLifecycleTransition::Mask,
    )
    .unwrap();

    let masked = rt
        .read_turn_items_page(&key, "turn-asst-att", None, 8, TranscriptReplayView::HostUi)
        .unwrap();
    match &masked.items_page.items[1].payload {
        TranscriptItemPayload::AssistantMessage(body) => {
            assert!(body.attachments.is_empty());
        }
        other => panic!("expected AssistantMessage, got {other:?}"),
    }
}

#[test]
fn v33_esp_bug_i1_propose_share_hydrates_tx_item_chunks() {
    struct ChunkShareOwner;
    impl ShareController for ChunkShareOwner {
        fn authenticate(&mut self, id: &bm_core::memory::authorization::SubjectRef) -> Result<()> {
            assert_eq!(id.subject_id, primary_human_subject_id("owner"));
            Ok(())
        }
        fn confirm(&mut self, r: ShareReview<'_>) -> Result<()> {
            assert_eq!(r.text, "chunked v32 share payload");
            Ok(())
        }
    }
    let flash = Arc::new(Flash::default());
    let store = handle(flash.clone(), Arc::new(Firmware::default())).unwrap();
    let mut registry = SubjectRegistry::single_agent_default("owner", "agent").unwrap();
    registry
        .upsert_subject(SubjectDescriptor::agent_persona(
            default_agent_subject_id("b"),
            "B",
        ))
        .unwrap();
    store.initialize_subject_registry(registry).unwrap();
    let clock = Arc::new(TestClock(AtomicU64::new(1_800_000_001)));
    let actor = |name| {
        let mut s = SubjectScopedRuntime::single_agent_default("owner", name, None).unwrap();
        s.actor_subject_id = primary_human_subject_id("owner");
        s
    };
    let a = MemoryRuntime::builder()
        .identity(MemoryIdentity::new("agent", "owner").unwrap())
        .scoped_runtime(actor("agent"))
        .scope(
            MemoryScope::new("chat", "test")
                .unwrap()
                .with_conversation_id("share-v32")
                .unwrap(),
        )
        .clock(clock.clone())
        .store(store.clone())
        .build()
        .unwrap();
    let b = MemoryRuntime::builder()
        .identity(MemoryIdentity::new("b", "owner").unwrap())
        .scoped_runtime(actor("b"))
        .scope(MemoryScope::new("chat", "family").unwrap())
        .clock(clock)
        .store(store.clone())
        .build()
        .unwrap();
    let key = ConversationKey::new(a.memory_space_id(), "chat", "share-v32").unwrap();
    a.create_conversation(CreateConversationIntent {
        key: key.clone(),
        title: Some("share".into()),
        external_thread_id: Some("test".into()),
        now_secs: 1_800_000_001,
    })
    .unwrap();
    a.begin_turn(BeginTurnIntent {
        key: key.clone(),
        turn_id: "t-share-1".into(),
        parent_turn_id: None,
        supersedes_turn_id: None,
        stale_open_turn_policy: StaleOpenTurnPolicy::Reject,
        initial_items: vec![TranscriptItemInput::UserMessage {
            text: "chunked v32 share payload".into(),
            attachments: Vec::new(),
            steering: false,
            observed_at: 1_800_000_002,
            reply_to_item_id: None,
            actor: None,
            external_content: false,
        }],
        source: v32_source(),
        actor: None,
        mounted_relationship_id: None,
        host_refs: Vec::new(),
        now_secs: 1_800_000_002,
    })
    .unwrap();
    a.append_turn_items(AppendTurnItemsIntent {
        key: key.clone(),
        turn_id: "t-share-1".into(),
        append_op_id: "app-share-1".into(),
        items: vec![TranscriptItemInput::AssistantMessage {
            text: "chunked reply".into(),
            attachments: Vec::new(),
            settlement: AssistantMessageSettlement::Complete,
            observed_at: 1_800_000_003,
            reply_to_item_id: None,
            actor: None,
            external_content: false,
        }],
        external_content_manifest: None,
        perception_source_uses: Vec::new(),
        now_secs: 1_800_000_003,
    })
    .unwrap();
    a.finish_turn(
        FinishTurnIntent {
            key,
            turn_id: "t-share-1".into(),
            terminal_status: TurnTerminalStatus::Completed,
            execution_observation: None,
            learning_input: None,
            selection_receipt_id: None,
            now_secs: 1_800_000_004,
        },
        None,
    )
    .unwrap();
    let proposal = store
        .propose_share(
            &a,
            ShareDraft {
                operation_id: "share-v32-op",
                conversation_id: "share-v32",
                turn_id: "t-share-1",
                sequence: 1,
                recipients: &[&b],
                expires_at: 1_900_000_000,
                reason: "verify tx_item hydration",
            },
        )
        .unwrap();
    let approved = store
        .decide_share(&a, &proposal, ShareAction::Approve, &mut ChunkShareOwner)
        .unwrap();
    let published = store
        .decide_share(&a, &approved, ShareAction::Publish, &mut ChunkShareOwner)
        .unwrap();
    assert_eq!(
        store.read_shared_message(&b, &published.id).unwrap(),
        "chunked v32 share payload"
    );
}

#[test]
fn v33_esp_bug_i2_finish_and_auto_interrupt_update_turn_receipt_digest() {
    struct YieldingLearningPort(usize);
    impl GovernanceExecutionPort for YieldingLearningPort {
        fn execute(
            &mut self,
            _: &AuthorizedGovernanceEnvelope,
            _: &ImmutableGovernanceExecutionBinding,
            _: &GovernanceEgressAuthority,
            _: &mut dyn GovernanceExecutionOperation,
        ) -> std::result::Result<(), GovernanceExecutionPortFailure> {
            self.0 += 1;
            Err(GovernanceExecutionPortFailure::Yielded {
                reason: CooperativeYieldReason::HostRequestedDeferral,
                retry_after_secs: 30,
            })
        }
    }
    let flash = Arc::new(Flash::default());
    let firmware = Arc::new(Firmware::default());
    let clock = Arc::new(TestClock(AtomicU64::new(1_800_000_001)));
    let rt = Arc::new(mount(
        handle(flash.clone(), firmware.clone()).unwrap(),
        clock.clone(),
    ));
    rt.install_governance_binding(MemoryGovernanceBindingInstallRequest {
        source_owner_id: "test-deployment".into(),
        source_config_id: "single-provider".into(),
        source_revision: 1,
        protocol: PostTurnGovernanceProviderProtocolV1::OllamaNative,
        endpoint: "http://127.0.0.1:11434/api".into(),
        model_id: "synthetic".into(),
        credential_reference: None,
        request_timeout_ms: 5_000,
        max_input_tokens: 1024,
        max_output_tokens: 256,
        provider_permission_generation: 1,
    })
    .unwrap();
    let key = ConversationKey::new(rt.memory_space_id(), "chat", "long").unwrap();
    rt.create_conversation(CreateConversationIntent {
        key: key.clone(),
        title: Some("digest-check".into()),
        external_thread_id: Some("test".into()),
        now_secs: 1_800_000_001,
    })
    .unwrap();
    rt.begin_turn(BeginTurnIntent {
        key: key.clone(),
        turn_id: "t-gov-1".into(),
        parent_turn_id: None,
        supersedes_turn_id: None,
        stale_open_turn_policy: StaleOpenTurnPolicy::Reject,
        initial_items: vec![
            TranscriptItemInput::UserMessage {
                text: "remember my espresso preference".into(),
                attachments: Vec::new(),
                steering: false,
                observed_at: 1_800_000_002,
                reply_to_item_id: None,
                actor: None,
                external_content: false,
            },
            TranscriptItemInput::AssistantMessage {
                text: "Noted: double espresso.".into(),
                attachments: Vec::new(),
                settlement: AssistantMessageSettlement::Complete,
                observed_at: 1_800_000_003,
                reply_to_item_id: None,
                actor: None,
                external_content: false,
            },
        ],
        source: v32_source(),
        actor: None,
        mounted_relationship_id: None,
        host_refs: Vec::new(),
        now_secs: 1_800_000_002,
    })
    .unwrap();
    rt.finish_turn(
        FinishTurnIntent {
            key: key.clone(),
            turn_id: "t-gov-1".into(),
            terminal_status: TurnTerminalStatus::Completed,
            execution_observation: None,
            learning_input: None,
            selection_receipt_id: None,
            now_secs: 1_800_000_003,
        },
        None,
    )
    .unwrap();
    clock.0.store(1_800_000_005, SeqCst);
    let engine = MemoryLearningEngine::attach(rt.clone()).unwrap();
    let mut port = YieldingLearningPort(0);
    let cycle = engine
        .run_due_cycle(
            MemoryLearningCycleRequest {
                lease_owner: "esp-worker".into(),
                lease_duration_secs: 60,
            },
            &mut port,
        )
        .unwrap();
    assert!(
        matches!(*cycle.outcome, MemoryLearningCycleOutcome::Yielded(_)),
        "expected settled receipt digest match to reach port, got {:?}",
        cycle.outcome
    );
    assert_eq!(port.0, 1);

    // Now test AutoInterrupt receipt digest synchronization + compaction governance lookup.
    rt.begin_turn(BeginTurnIntent {
        key: key.clone(),
        turn_id: "t-open-crash".into(),
        parent_turn_id: None,
        supersedes_turn_id: None,
        stale_open_turn_policy: StaleOpenTurnPolicy::Reject,
        initial_items: vec![TranscriptItemInput::UserMessage {
            text: "interrupted request".into(),
            attachments: Vec::new(),
            steering: false,
            observed_at: 1_800_000_010,
            reply_to_item_id: None,
            actor: None,
            external_content: false,
        }],
        source: v32_source(),
        actor: None,
        mounted_relationship_id: None,
        host_refs: Vec::new(),
        now_secs: 1_800_000_010,
    })
    .unwrap();
    let interrupted = rt
        .begin_turn(BeginTurnIntent {
            key: key.clone(),
            turn_id: "t-after-crash".into(),
            parent_turn_id: None,
            supersedes_turn_id: None,
            stale_open_turn_policy: StaleOpenTurnPolicy::AutoInterrupt,
            initial_items: vec![TranscriptItemInput::UserMessage {
                text: "follow-up after crash".into(),
                attachments: Vec::new(),
                steering: false,
                observed_at: 1_800_000_011,
                reply_to_item_id: None,
                actor: None,
                external_content: false,
            }],
            source: v32_source(),
            actor: None,
            mounted_relationship_id: None,
            host_refs: Vec::new(),
            now_secs: 1_800_000_011,
        })
        .unwrap();
    assert_eq!(
        interrupted.auto_interrupted_turn_id.as_deref(),
        Some("t-open-crash")
    );
    rt.finish_turn(
        FinishTurnIntent {
            key: key.clone(),
            turn_id: "t-after-crash".into(),
            terminal_status: TurnTerminalStatus::Completed,
            execution_observation: None,
            learning_input: None,
            selection_receipt_id: None,
            now_secs: 1_800_000_012,
        },
        None,
    )
    .unwrap();
    let compact = rt
        .compact_conversation(MemoryConversationCompactionRequest {
            key,
            through_sequence: 3,
            operation: bm_core::memory::MemoryMutationOperationIdentity::new(
                "compact-after-auto-interrupt",
                rt.memory_space_id(),
                rt.subject_id(),
                rt.scoped_runtime().actor_subject_id.as_str(),
                bm_core::memory::MemoryMutationOperationKind::ConversationCompaction,
            )
            .unwrap(),
            request_governance: true,
        })
        .unwrap();
    assert!(compact.governance_requested);
}

fn privacy_turn(key: &ConversationKey, id: &str) -> BeginTurnIntent {
    BeginTurnIntent {
        key: key.clone(),
        turn_id: id.into(),
        parent_turn_id: None,
        supersedes_turn_id: None,
        stale_open_turn_policy: StaleOpenTurnPolicy::Reject,
        source: v32_source(),
        actor: None,
        mounted_relationship_id: None,
        host_refs: vec![],
        initial_items: vec![TranscriptItemInput::UserMessage {
            text: format!("private-{id}"),
            attachments: vec![],
            steering: false,
            observed_at: 1_800_000_000,
            reply_to_item_id: None,
            actor: None,
            external_content: false,
        }],
        now_secs: 1_800_000_001,
    }
}

#[test]
fn v34_esp_delete_open_with_deferred_pages_never_replays_old_contents() {
    let flash = Arc::new(Flash::default());
    let fw = Arc::new(Firmware::default());
    let rt = runtime(flash.clone(), fw.clone());
    let key = ConversationKey::new(rt.memory_space_id(), "chat", "privacy").unwrap();
    rt.begin_turn(privacy_turn(&key, "old")).unwrap();
    rt.finish_turn(
        FinishTurnIntent {
            key: key.clone(),
            turn_id: "old".into(),
            terminal_status: TurnTerminalStatus::Completed,
            execution_observation: None,
            learning_input: None,
            selection_receipt_id: None,
            now_secs: 1_800_000_002,
        },
        None,
    )
    .unwrap();
    rt.begin_turn(privacy_turn(&key, "active")).unwrap();
    let append = |i: u32| AppendTurnItemsIntent {
        key: key.clone(),
        turn_id: "active".into(),
        append_op_id: format!("op-{i}"),
        items: vec![TranscriptItemInput::AssistantMessage {
            text: format!("private-{i}-{}", "m".repeat(215)),
            attachments: vec![],
            settlement: AssistantMessageSettlement::Complete,
            observed_at: 1_800_000_002,
            reply_to_item_id: None,
            actor: None,
            external_content: false,
        }],
        perception_source_uses: vec![],
        external_content_manifest: None,
        now_secs: 1_800_000_002,
    };
    for idx in 0..65 {
        rt.append_turn_items(append(idx)).unwrap();
    }
    drop(rt);
    let rt = runtime(flash.clone(), fw.clone());
    let mut first = append(0);
    first.now_secs += 1;
    assert!(rt.append_turn_items(first.clone()).unwrap().already_applied);
    first.items = append(5).items;
    assert!(rt.append_turn_items(first).is_err());
    let report = rt
        .request_transcript_lifecycle(MemoryTranscriptLifecycleRequest {
            memory_space_id: key.memory_space_id.clone(),
            channel_id: key.channel_id.clone(),
            conversation_id: key.conversation_id.clone(),
            turn_id: None,
            transition: TranscriptLifecycleTransition::DeleteRaw,
            reason: "erase".into(),
        })
        .unwrap();
    assert_eq!(report.transcript.affected_turns, 2);
    assert!(rt.verify_transcript_raw_deleted(&key, "active").is_err());
    let verify_hidden = |rt: &MemoryRuntime| {
        for id in ["old", "active"] {
            for view in [
                TranscriptReplayView::HostUi,
                TranscriptReplayView::ModelContext,
            ] {
                assert!(rt.read_turn_items_page(&key, id, None, 1, view).is_err());
            }
            assert!(rt.begin_turn(privacy_turn(&key, id)).is_err());
        }
    };
    verify_hidden(&rt);
    drop(rt);
    let rt = runtime(flash, fw);
    verify_hidden(&rt);
    for _ in 0..10 {
        rt.run_retention_compaction(MemoryRetentionCompactionRequest {
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
        })
        .unwrap();
    }
    verify_hidden(&rt);
    rt.verify_transcript_raw_deleted(&key, "active").unwrap();
    rt.verify_transcript_raw_deleted(&key, "old").unwrap();
    assert_eq!(
        rt.begin_turn(privacy_turn(&key, "new"))
            .unwrap()
            .header
            .turn_seq,
        3
    );
}

#[test]
fn v34_esp_single_open_cancel_and_spill_visibility() {
    let rt = runtime(Arc::new(Flash::default()), Arc::new(Firmware::default()));
    let key = ConversationKey::new(rt.memory_space_id(), "chat", "privacy-single").unwrap();
    rt.begin_turn(privacy_turn(&key, "first")).unwrap();
    assert!(
        rt.finalize_turn(turn(&rt, "privacy-single", 1)).is_err(),
        "canonical append must not jump ahead of an open turn"
    );
    let target = TranscriptLifecycleGranularity::Turn {
        turn_id: "first".into(),
    };
    for denied in [
        TranscriptLifecycleTransition::Archive,
        TranscriptLifecycleTransition::Restore,
        TranscriptLifecycleTransition::Mask,
    ] {
        assert!(rt
            .transition_transcript_lifecycle(&key, &target, denied)
            .is_err());
    }
    assert_eq!(
        rt.transition_transcript_lifecycle(&key, &target, TranscriptLifecycleTransition::DeleteRaw)
            .unwrap()
            .affected_turns,
        1
    );
    rt.verify_transcript_raw_deleted(&key, "first").unwrap();
    assert_eq!(
        rt.begin_turn(privacy_turn(&key, "spill"))
            .unwrap()
            .header
            .turn_seq,
        2
    );
    let output = format!(
        "private-head{}private-tail",
        "x".repeat(
            rt.runtime_budget()
                .transcript_governance_budget
                .tool_payload_inline_max_bytes
        )
    );
    let append = AppendTurnItemsIntent {
        key: key.clone(),
        turn_id: "spill".into(),
        append_op_id: "result".into(),
        items: vec![TranscriptItemInput::ToolResult {
            call_id: "read".into(),
            tool_name: "read".into(),
            outcome: ToolResultOutcome::Succeeded,
            summary: "safe".into(),
            output,
            exit_code: None,
            duration_ms: None,
            external_content: false,
            external_spill_hint: Some("/tmp/private-hint".into()),
            observed_at: 1_800_000_002,
            reply_to_item_id: None,
            actor: None,
        }],
        perception_source_uses: vec![],
        external_content_manifest: None,
        now_secs: 1_800_000_002,
    };
    rt.append_turn_items(append).unwrap();
    let begin = privacy_turn(&key, "spill");
    let retry = rt.begin_turn(begin.clone()).unwrap();
    assert!(retry.already_committed);
    assert_eq!(retry.items.len(), begin.initial_items.len());
    assert!(!serde_json::to_string(&retry)
        .unwrap()
        .contains("/tmp/private-hint"));
    let mut divergent = begin;
    divergent.parent_turn_id = Some("other".into());
    assert!(rt.begin_turn(divergent).is_err());
    rt.finish_turn(
        FinishTurnIntent {
            key: key.clone(),
            turn_id: "spill".into(),
            terminal_status: TurnTerminalStatus::Completed,
            execution_observation: None,
            learning_input: None,
            selection_receipt_id: None,
            now_secs: 1_800_000_003,
        },
        None,
    )
    .unwrap();
    let view = |v| {
        serde_json::to_string(&rt.read_turn_items_page(&key, "spill", None, 8, v).unwrap()).unwrap()
    };
    assert!(view(TranscriptReplayView::HostUi).contains("private-hint"));
    let model = view(TranscriptReplayView::ModelContext);
    assert!(model.contains("safe"));
    assert!(
        !model.contains("private-hint")
            && !model.contains("private-head")
            && !model.contains("private-tail")
    );
}

#[test]
fn v34_esp_recreated_subject_reuses_durable_turn_id_without_old_history() {
    let flash = Arc::new(Flash::default());
    let fw = Arc::new(Firmware::default());
    let store = handle(flash.clone(), fw.clone()).unwrap();
    let old = mount(
        store.clone(),
        Arc::new(TestClock(AtomicU64::new(1_800_000_000))),
    );
    let key = ConversationKey::new(old.memory_space_id(), "chat", "recreate").unwrap();
    let operation = |rt: &MemoryRuntime| {
        MemoryMutationOperationIdentity::new(
            "same-op",
            rt.memory_space_id(),
            rt.subject_id(),
            &rt.scoped_runtime().actor_subject_id,
            MemoryMutationOperationKind::BeginTurn,
        )
        .unwrap()
    };
    let first = old
        .begin_turn_durable(privacy_turn(&key, "reuse"), operation(&old))
        .unwrap();
    let current = store
        .subject_authority_root(old.memory_space_id())
        .unwrap()
        .unwrap();
    let id = current.registry.active_ref(old.subject_id()).unwrap();
    let original = current.registry.subject(old.subject_id()).unwrap().clone();
    let mut retired = original.clone();
    retired.lifecycle_state = SubjectLifecycleState::Retired;
    let mut rows = current.registry.clone();
    rows.upsert_subject(retired).unwrap();
    let retired = store
        .compare_exchange_subject_registry(&current, rows)
        .unwrap();
    let mut rows = retired.registry.clone();
    rows.recreate_subject(&id, original).unwrap();
    store
        .compare_exchange_subject_registry(&retired, rows)
        .unwrap();
    assert!(old
        .begin_turn_durable(privacy_turn(&key, "reuse"), operation(&old))
        .is_err());
    let new = mount(
        store.clone(),
        Arc::new(TestClock(AtomicU64::new(1_800_000_005))),
    );
    assert!(new
        .read_turn_items_page(&key, "reuse", None, 2, TranscriptReplayView::HostUi)
        .is_err());
    let mut begin = privacy_turn(&key, "reuse");
    if let TranscriptItemInput::UserMessage { text, .. } = &mut begin.initial_items[0] {
        *text = "second-generation".into();
    }
    assert!(new
        .begin_turn_durable(begin.clone(), first.receipt.identity.clone())
        .is_err());
    let second = new
        .begin_turn_durable(begin.clone(), operation(&new))
        .unwrap();
    assert!(!second.replayed);
    assert_eq!(second.receipt.identity.mounted_incarnation(), 2);
    assert_ne!(
        first.receipt.identity.storage_key(),
        second.receipt.identity.storage_key()
    );
    drop((old, new, store));
    let new = runtime(flash, fw);
    assert!(
        new.begin_turn_durable(begin, operation(&new))
            .unwrap()
            .replayed
    );
    let view = new
        .read_turn_items_page(&key, "reuse", None, 2, TranscriptReplayView::HostUi)
        .unwrap();
    let payload = serde_json::to_string(&view).unwrap();
    assert!(payload.contains("second-generation") && !payload.contains("private-reuse"));
}

#[test]
fn v34_interrupted_esp_open_delete_publishes_head_and_tombstone_together() {
    for (cut, committed) in [
        (Cut::PartialPage, false),
        (Cut::SwitchedRoot, false),
        (Cut::TornSeal, false),
        (Cut::Sealed, true),
    ] {
        let flash = Arc::new(Flash::default());
        let fw = Arc::new(Firmware::default());
        let rt = runtime(flash.clone(), fw.clone());
        let key = ConversationKey::new(rt.memory_space_id(), "chat", "erase-cut").unwrap();
        rt.begin_turn(privacy_turn(&key, "open")).unwrap();
        flash.arm(cut);
        let err = rt
            .transition_transcript_lifecycle(
                &key,
                &TranscriptLifecycleGranularity::Conversation,
                TranscriptLifecycleTransition::DeleteRaw,
            )
            .unwrap_err();
        assert_eq!(err.stage(), "test_power_cut");
        drop(rt);
        let rt = runtime(flash, fw);
        let meta = rt.read_conversation_meta(&key).unwrap().unwrap();
        assert_eq!(meta.active_turn_id.is_none(), committed);
        assert_eq!(meta.last_settled_turn_seq, u64::from(committed));
        assert_eq!(
            rt.verify_transcript_raw_deleted(&key, "open").is_ok(),
            committed
        );
        let read = rt.read_turn_items_page(&key, "open", None, 1, TranscriptReplayView::HostUi);
        if committed {
            assert!(read.is_err());
        } else {
            assert!(serde_json::to_string(&read.unwrap())
                .unwrap()
                .contains("private-open"));
        }
    }
}

#[test]
fn esp_v32_withdrawal_cancels_previously_failed_governance_job_cleanly() {
    use bm_core::memory::{PostTurnGovernanceJobStatusV2, PostTurnGovernanceProviderProtocolV1};
    use bm_core::Error;
    use bm_sdk::{
        GovernanceEgressAuthority, GovernanceExecutionOperation, GovernanceExecutionPort,
        GovernanceExecutionPortFailure, ImmutableGovernanceExecutionBinding,
        MemoryGovernanceBindingInstallRequest, MemoryGovernanceJobStatusRequest,
        MemoryLearningCycleOutcome, MemoryLearningCycleRequest, MemoryLearningEngine,
    };

    struct EspRetryFailPort;
    impl GovernanceExecutionPort for EspRetryFailPort {
        fn execute(
            &mut self,
            _: &bm_sdk::AuthorizedGovernanceEnvelope,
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

    let flash = Arc::new(Flash::default());
    let fw = Arc::new(Firmware::default());
    let clock = Arc::new(TestClock(AtomicU64::new(1_800_000_100)));
    let rt = Arc::new(mount(handle(flash, fw).unwrap(), clock.clone()));
    rt.install_governance_binding(MemoryGovernanceBindingInstallRequest {
        source_owner_id: "esp-owner".into(),
        source_config_id: "esp-provider".into(),
        source_revision: 1,
        protocol: PostTurnGovernanceProviderProtocolV1::OllamaNative,
        endpoint: "http://127.0.0.1:11434/api".into(),
        model_id: "esp-model".into(),
        credential_reference: None,
        request_timeout_ms: 15_000,
        max_input_tokens: 2048,
        max_output_tokens: 512,
        provider_permission_generation: 1,
    })
    .unwrap();

    let key = ConversationKey::new(rt.memory_space_id(), "chat", "esp-fail-cancel").unwrap();
    rt.finalize_unified_turn(
        BeginTurnIntent {
            key: key.clone(),
            turn_id: "turn-esp-fail".into(),
            parent_turn_id: None,
            supersedes_turn_id: None,
            stale_open_turn_policy: StaleOpenTurnPolicy::Reject,
            initial_items: vec![
                TranscriptItemInput::UserMessage {
                    text: "esp failure withdrawal test".into(),
                    attachments: Vec::new(),
                    steering: false,
                    observed_at: 1_800_000_100,
                    reply_to_item_id: None,
                    actor: None,
                    external_content: false,
                },
                TranscriptItemInput::AssistantMessage {
                    text: "esp answer".into(),
                    attachments: Vec::new(),
                    settlement: AssistantMessageSettlement::Complete,
                    observed_at: 1_800_000_101,
                    reply_to_item_id: None,
                    actor: None,
                    external_content: false,
                },
            ],
            source: v32_source(),
            actor: None,
            mounted_relationship_id: None,
            host_refs: Vec::new(),
            now_secs: 1_800_000_100,
        },
        Vec::new(),
        TurnTerminalStatus::Completed,
        None,
        None,
        None,
    )
    .unwrap();

    let engine = MemoryLearningEngine::attach(rt.clone()).unwrap();
    let cycle = engine
        .run_due_cycle(
            MemoryLearningCycleRequest {
                lease_owner: "esp-worker-fail".into(),
                lease_duration_secs: 60,
            },
            &mut EspRetryFailPort,
        )
        .unwrap();
    let MemoryLearningCycleOutcome::Retrying(retrying) = *cycle.outcome else {
        panic!("expected Retrying outcome, got {:?}", cycle.outcome);
    };
    let job_id = retrying.job.job_id;

    let failed = rt
        .governance_job_status(MemoryGovernanceJobStatusRequest {
            job_id: job_id.clone(),
        })
        .unwrap()
        .job;
    assert!(failed.last_error_class.is_some());
    assert!(failed.last_failure_stage.is_some());
    assert!(failed.last_failure_code.is_some());

    clock.0.fetch_add(10, SeqCst);
    rt.transition_transcript_lifecycle(
        &key,
        &TranscriptLifecycleGranularity::Turn {
            turn_id: "turn-esp-fail".into(),
        },
        TranscriptLifecycleTransition::DeleteRaw,
    )
    .unwrap();

    // Advance past retry backoff so the ESP worker inspects the withdrawn job
    // and transitions it through `mark_esp_gov_job_cancelled` (`job.cancel(...)`).
    let retry_due = failed.next_attempt_at.unwrap_or(1_800_000_200);
    clock.0.store(retry_due.saturating_add(5), SeqCst);
    let _ = engine
        .run_due_cycle(
            MemoryLearningCycleRequest {
                lease_owner: "esp-worker-cancel".into(),
                lease_duration_secs: 60,
            },
            &mut EspRetryFailPort,
        )
        .unwrap();

    let cancelled = rt
        .governance_job_status(MemoryGovernanceJobStatusRequest { job_id })
        .unwrap()
        .job;
    assert_eq!(cancelled.status, PostTurnGovernanceJobStatusV2::Cancelled);
    assert!(cancelled.last_error_class.is_none());
    assert!(cancelled.last_failure_stage.is_none());
    assert!(cancelled.last_failure_code.is_none());
    assert!(cancelled.attempt_authority.is_none());
    cancelled.validate().unwrap();
}

#[test]
fn esp_v32_selection_receipt_incremental_ttl_and_producer_fail_closed() {
    use bm_core::memory::{
        AgentToolUsageFeedbackV3, PostTurnLearningInputV3, ProceduralFeedbackAuthorityV2,
        ProceduralProjectionBindingV1, ProceduralSourceSensitivity, ToolExecutionFactV1,
        ToolExecutionOutcome,
    };
    use bm_core::skills::AgentToolRegistryRef;
    use bm_sdk::{
        MemoryProjectionRequest, MemoryRecallTemporalOperation, PressureLevel,
        RuntimeLifecycleModeInput,
    };

    let flash = Arc::new(Flash::default());
    let fw = Arc::new(Firmware::default());
    let clock = Arc::new(TestClock(AtomicU64::new(1_800_000_100)));
    let rt = Arc::new(mount(handle(flash, fw).unwrap(), clock.clone()));
    let key = ConversationKey::new(rt.memory_space_id(), "chat", "long").unwrap();

    rt.begin_turn(BeginTurnIntent {
        key: key.clone(),
        turn_id: "esp-inc-1".into(),
        parent_turn_id: None,
        supersedes_turn_id: None,
        stale_open_turn_policy: StaleOpenTurnPolicy::Reject,
        initial_items: vec![TranscriptItemInput::UserMessage {
            text: "esp incremental receipt".into(),
            attachments: Vec::new(),
            steering: false,
            observed_at: 1_800_000_100,
            reply_to_item_id: None,
            actor: None,
            external_content: false,
        }],
        source: v32_source(),
        actor: None,
        mounted_relationship_id: None,
        host_refs: Vec::new(),
        now_secs: 1_800_000_100,
    })
    .unwrap();

    clock.0.store(1_800_000_102, SeqCst);
    let proj = rt
        .project(MemoryProjectionRequest {
            binding: ProceduralProjectionBindingV1::Turn {
                turn_id: "esp-inc-1".into(),
            },
            temporal_operation: MemoryRecallTemporalOperation::Current,
            user_query: "esp incremental receipt".into(),
            system_max_len: 2048,
            recent_messages_limit: 4,
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
            structured_query_facets: Vec::new(),
            tool_registry_refs: Vec::new(),
        })
        .unwrap();
    let receipt = proj
        .report()
        .selection_receipt()
        .expect("esp signed receipt")
        .clone();
    assert_eq!(receipt.issued_at, 1_800_000_102);

    let mut auth_input = PostTurnLearningInputV3::empty();
    auth_input
        .agent_tool_feedback
        .push(AgentToolUsageFeedbackV3 {
            registry_ref: AgentToolRegistryRef::new("reg", "fp"),
            tool_id: "tool".into(),
            schema_fingerprint: "schema".into(),
            execution_facts: vec![ToolExecutionFactV1 {
                observation_id: "obs-1".into(),
                call_id: "call-1".into(),
                outcome: ToolExecutionOutcome::Succeeded,
                source_sensitivity: ProceduralSourceSensitivity::NonPrivate,
                started_at: Some(1_800_000_103),
                completed_at: Some(1_800_000_104),
            }],
            method_evidence: Vec::new(),
        });
    let cap_err = rt
        .finish_turn(
            FinishTurnIntent {
                key: key.clone(),
                turn_id: "esp-inc-1".into(),
                terminal_status: TurnTerminalStatus::Completed,
                execution_observation: None,
                learning_input: Some(Box::new(auth_input)),
                selection_receipt_id: None,
                now_secs: 1_800_000_105,
            },
            None,
        )
        .unwrap_err();
    assert!(
        format!("{cap_err:?}").contains("CapabilityUnavailable"),
        "expected CapabilityUnavailable, got {cap_err:?}"
    );

    let mut tampered = receipt.clone();
    tampered.authority_tag = format!("sha256:{}", "0".repeat(64));
    let mut tampered_input = PostTurnLearningInputV3::empty();
    tampered_input.selection_receipt = Some(tampered);
    assert!(rt
        .finish_turn(
            FinishTurnIntent {
                key: key.clone(),
                turn_id: "esp-inc-1".into(),
                terminal_status: TurnTerminalStatus::Completed,
                execution_observation: None,
                learning_input: Some(Box::new(tampered_input)),
                selection_receipt_id: None,
                now_secs: 1_800_000_105,
            },
            None,
        )
        .is_err());

    clock.0.store(receipt.expires_at + 10, SeqCst);
    let mut backdated_input = PostTurnLearningInputV3::empty();
    backdated_input.selection_receipt = Some(receipt.clone());
    assert!(rt
        .finish_turn(
            FinishTurnIntent {
                key: key.clone(),
                turn_id: "esp-inc-1".into(),
                terminal_status: TurnTerminalStatus::Completed,
                execution_observation: None,
                learning_input: Some(Box::new(backdated_input)),
                selection_receipt_id: None,
                now_secs: 1_800_000_105,
            },
            None,
        )
        .is_err());

    clock.0.store(1_800_000_105, SeqCst);
    let mut valid_input = PostTurnLearningInputV3::empty();
    valid_input.selection_receipt = Some(receipt.clone());
    let report = rt
        .finish_turn(
            FinishTurnIntent {
                key,
                turn_id: "esp-inc-1".into(),
                terminal_status: TurnTerminalStatus::Completed,
                execution_observation: None,
                learning_input: Some(Box::new(valid_input)),
                selection_receipt_id: None,
                now_secs: 1_800_000_105,
            },
            None,
        )
        .unwrap();
    let evidence = report
        .header
        .learning_evidence
        .as_deref()
        .expect("admitted evidence");
    assert_eq!(evidence.authority, ProceduralFeedbackAuthorityV2::Empty);
    assert_eq!(
        Some(evidence.canonical_turn_digest.as_str()),
        report.header.canonical_turn_digest.as_deref()
    );
    assert_eq!(evidence.selection_receipt.as_ref(), Some(&receipt));
}

#[test]
fn v35_esp_finalize_unified_turn_is_single_commit_and_rolls_back_atomically_on_failure() {
    let flash = Arc::new(Flash::default());
    let fw = Arc::new(Firmware::default());
    let clock = Arc::new(TestClock(AtomicU64::new(1_800_001_000)));
    let rt = mount(handle(flash.clone(), fw).unwrap(), clock.clone());
    let key = ConversationKey::new(rt.memory_space_id(), "chat", "atomic-fin").unwrap();
    let user_msg = |t: &str, at: u64| TranscriptItemInput::UserMessage {
        text: t.into(),
        attachments: Vec::new(),
        steering: false,
        observed_at: at,
        reply_to_item_id: None,
        actor: None,
        external_content: false,
    };
    let tool_call = |id: &str, at: u64| TranscriptItemInput::ToolCall {
        call_id: id.into(),
        tool_name: "sensor.read".into(),
        arguments_json: r#"{"ch":1}"#.into(),
        risk_level: None,
        observed_at: at,
        reply_to_item_id: None,
        actor: None,
    };
    let tool_res = |id: &str, at: u64| TranscriptItemInput::ToolResult {
        call_id: id.into(),
        tool_name: "sensor.read".into(),
        outcome: ToolResultOutcome::Succeeded,
        summary: "ok".into(),
        output: "24C".into(),
        exit_code: Some(0),
        duration_ms: Some(12),
        external_content: false,
        external_spill_hint: None,
        observed_at: at,
        reply_to_item_id: None,
        actor: None,
    };
    let asst_msg = |t: &str, at: u64| TranscriptItemInput::AssistantMessage {
        text: t.into(),
        attachments: Vec::new(),
        settlement: AssistantMessageSettlement::Complete,
        observed_at: at,
        reply_to_item_id: None,
        actor: None,
        external_content: false,
    };
    let mk_begin =
        |tid: &str, sup: Option<&str>, items: Vec<TranscriptItemInput>, at: u64| BeginTurnIntent {
            key: key.clone(),
            turn_id: tid.into(),
            parent_turn_id: None,
            supersedes_turn_id: sup.map(str::to_owned),
            stale_open_turn_policy: StaleOpenTurnPolicy::AutoInterrupt,
            initial_items: items,
            source: v32_source(),
            actor: None,
            mounted_relationship_id: None,
            host_refs: Vec::new(),
            now_secs: at,
        };

    // Open stale turn with an unclosed ToolCall.
    rt.begin_turn(mk_begin(
        "t-stale",
        None,
        vec![
            user_msg("stale", 1_800_001_000),
            tool_call("c-stale", 1_800_001_001),
        ],
        1_800_001_000,
    ))
    .unwrap();
    let rev_before = rt.read_conversation_meta(&key).unwrap().unwrap().revision;
    let writes_before = flash.writes.load(SeqCst);
    let seals_before = flash.wal_seals.load(SeqCst);

    // 5 failure modes under AutoInterrupt must leave zero Flash writes and untouched stale Open turn.
    assert!(rt
        .finalize_unified_turn(
            mk_begin(
                "t-stale",
                None,
                vec![user_msg("dup", 1_800_001_010)],
                1_800_001_010
            ),
            vec![asst_msg("a", 1_800_001_011)],
            TurnTerminalStatus::Completed,
            None,
            None,
            None,
        )
        .is_err());
    assert!(rt
        .finalize_unified_turn(
            mk_begin(
                "t-open-tool",
                None,
                vec![
                    user_msg("u", 1_800_001_010),
                    tool_call("c-open", 1_800_001_011)
                ],
                1_800_001_010,
            ),
            vec![asst_msg("a", 1_800_001_012)],
            TurnTerminalStatus::Completed,
            None,
            None,
            None,
        )
        .is_err());
    assert!(rt
        .finalize_unified_turn(
            mk_begin(
                "t-bad-sup-missing",
                Some("missing-turn"),
                vec![user_msg("u", 1_800_001_010)],
                1_800_001_010
            ),
            vec![asst_msg("a", 1_800_001_011)],
            TurnTerminalStatus::Completed,
            None,
            None,
            None,
        )
        .is_err());
    assert!(rt
        .finalize_unified_turn(
            mk_begin(
                "t-bad-sup-open",
                Some("t-stale"),
                vec![user_msg("u", 1_800_001_010)],
                1_800_001_010
            ),
            vec![asst_msg("a", 1_800_001_011)],
            TurnTerminalStatus::Completed,
            None,
            None,
            None,
        )
        .is_err());
    assert!(rt
        .finalize_unified_turn(
            mk_begin(
                "t-over-batch",
                None,
                vec![user_msg("u", 1_800_001_010)],
                1_800_001_010
            ),
            vec![
                asst_msg("1", 1_800_001_011),
                asst_msg("2", 1_800_001_012),
                asst_msg("3", 1_800_001_013)
            ],
            TurnTerminalStatus::Completed,
            None,
            None,
            None,
        )
        .is_err());

    assert_eq!(flash.writes.load(SeqCst), writes_before);
    assert_eq!(flash.wal_seals.load(SeqCst), seals_before);
    let meta_after_fails = rt.read_conversation_meta(&key).unwrap().unwrap();
    assert_eq!(meta_after_fails.active_turn_id.as_deref(), Some("t-stale"));
    assert_eq!(meta_after_fails.revision, rev_before);

    // Valid atomic finalize with AutoInterrupt + follow_up_items + execution_observation = 1 WAL seal.
    let obs = Box::new(TurnExecutionObservation {
        key: key.clone(),
        mounted_subject_id: rt.subject_id().to_owned(),
        relationship_id: None,
        turn_id: "t-ok".into(),
        turn_seq: 2,
        observed_at: 1_800_001_020,
        ledger: Box::new(TurnLedger::default()),
    });
    let rep = rt
        .finalize_unified_turn(
            mk_begin(
                "t-ok",
                None,
                vec![
                    user_msg("ok", 1_800_001_020),
                    tool_call("c-ok", 1_800_001_021),
                ],
                1_800_001_020,
            ),
            vec![
                tool_res("c-ok", 1_800_001_022),
                asst_msg("done", 1_800_001_023),
            ],
            TurnTerminalStatus::Completed,
            Some(obs),
            None,
            None,
        )
        .unwrap();
    assert_eq!(flash.wal_seals.load(SeqCst) - seals_before, 1);
    assert_eq!(
        rep.header.turn_phase,
        TurnPhase::Settled(TurnTerminalStatus::Completed)
    );
    assert_eq!(rep.header.item_count, 4);
    assert_eq!(rep.meta.active_turn_id, None);
    assert_eq!(rep.meta.revision, rev_before + 1);
    assert_eq!(
        rep.meta.last_execution_observation_turn_id.as_deref(),
        Some("t-ok")
    );
    let stale_page = rt
        .read_turn_items_page(&key, "t-stale", None, 8, TranscriptReplayView::HostUi)
        .unwrap();
    assert_eq!(
        stale_page.header.turn_phase,
        TurnPhase::Settled(TurnTerminalStatus::InterruptedByCrash)
    );
    assert_eq!(stale_page.header.item_count, 3);
    let mut total_stale_items = stale_page.items_page.items.len();
    if let Some(cursor) = stale_page.items_page.next_item_cursor.as_ref() {
        let p2 = rt
            .read_turn_items_page(
                &key,
                "t-stale",
                Some(cursor),
                8,
                TranscriptReplayView::HostUi,
            )
            .unwrap();
        total_stale_items += p2.items_page.items.len();
    }
    assert_eq!(total_stale_items, 3);
}

#[test]
fn v35_esp_finalize_unified_turn_preserves_split_batch_budget_for_3_plus_3_and_2_plus_2() {
    let user_msg = |t: &str, at: u64| TranscriptItemInput::UserMessage {
        text: t.into(),
        attachments: Vec::new(),
        steering: false,
        observed_at: at,
        reply_to_item_id: None,
        actor: None,
        external_content: false,
    };
    let asst_msg = |t: &str, at: u64| TranscriptItemInput::AssistantMessage {
        text: t.into(),
        attachments: Vec::new(),
        settlement: AssistantMessageSettlement::Complete,
        observed_at: at,
        reply_to_item_id: None,
        actor: None,
        external_content: false,
    };

    // Case A: No-PSRAM Firmware (max_items_per_append_batch == 2) -> 2 + 2 = 4 succeeds in 1 WAL seal.
    let flash_a = Arc::new(Flash::default());
    let rt_a = mount(
        handle(flash_a.clone(), Arc::new(Firmware::default())).unwrap(),
        Arc::new(TestClock(AtomicU64::new(1_800_002_000))),
    );
    let key_a = ConversationKey::new(rt_a.memory_space_id(), "chat", "split-2-2").unwrap();
    let seals_a = flash_a.wal_seals.load(SeqCst);
    let rep_a = rt_a
        .finalize_unified_turn(
            BeginTurnIntent {
                key: key_a,
                turn_id: "t-2-2".into(),
                parent_turn_id: None,
                supersedes_turn_id: None,
                stale_open_turn_policy: StaleOpenTurnPolicy::Reject,
                initial_items: vec![user_msg("u1", 1_800_002_000), user_msg("u2", 1_800_002_001)],
                source: v32_source(),
                actor: None,
                mounted_relationship_id: None,
                host_refs: Vec::new(),
                now_secs: 1_800_002_000,
            },
            vec![asst_msg("a1", 1_800_002_002), asst_msg("a2", 1_800_002_003)],
            TurnTerminalStatus::Completed,
            None,
            None,
            None,
        )
        .unwrap();
    assert_eq!(rep_a.header.item_count, 4);
    assert_eq!(flash_a.wal_seals.load(SeqCst) - seals_a, 1);

    // Case B: 8 MiB PSRAM Firmware (EspEmbeddedSdk max_items_per_append_batch == 4) -> 3 + 3 = 6 succeeds in 1 seal.
    let flash_b = Arc::new(Flash::default());
    let fw_b = Arc::new(Firmware::default());
    fw_b.psram.store(8 * 1024 * 1024, SeqCst);
    let rt_b = mount(
        handle(flash_b.clone(), fw_b).unwrap(),
        Arc::new(TestClock(AtomicU64::new(1_800_002_100))),
    );
    let key_b = ConversationKey::new(rt_b.memory_space_id(), "chat", "split-3-3").unwrap();
    let seals_b = flash_b.wal_seals.load(SeqCst);
    let rep_b = rt_b
        .finalize_unified_turn(
            BeginTurnIntent {
                key: key_b.clone(),
                turn_id: "t-3-3".into(),
                parent_turn_id: None,
                supersedes_turn_id: None,
                stale_open_turn_policy: StaleOpenTurnPolicy::Reject,
                initial_items: vec![
                    user_msg("u1", 1_800_002_100),
                    user_msg("u2", 1_800_002_101),
                    user_msg("u3", 1_800_002_102),
                ],
                source: v32_source(),
                actor: None,
                mounted_relationship_id: None,
                host_refs: Vec::new(),
                now_secs: 1_800_002_100,
            },
            vec![
                asst_msg("a1", 1_800_002_103),
                asst_msg("a2", 1_800_002_104),
                asst_msg("a3", 1_800_002_105),
            ],
            TurnTerminalStatus::Completed,
            None,
            None,
            None,
        )
        .unwrap();
    assert_eq!(rep_b.header.item_count, 6);
    assert_eq!(flash_b.wal_seals.load(SeqCst) - seals_b, 1);

    // Over-batch (batch > max_items_per_append_batch) fails with zero Flash writes.
    let max_b = rt_b
        .runtime_budget()
        .transcript_governance_budget
        .max_items_per_append_batch;
    let writes_b = flash_b.writes.load(SeqCst);
    assert!(rt_b
        .finalize_unified_turn(
            BeginTurnIntent {
                key: key_b,
                turn_id: "t-over".into(),
                parent_turn_id: None,
                supersedes_turn_id: None,
                stale_open_turn_policy: StaleOpenTurnPolicy::Reject,
                initial_items: vec![user_msg("u", 1_800_002_200)],
                source: v32_source(),
                actor: None,
                mounted_relationship_id: None,
                host_refs: Vec::new(),
                now_secs: 1_800_002_200,
            },
            (0..=max_b)
                .map(|i| asst_msg(&format!("a{i}"), 1_800_002_201 + i as u64))
                .collect(),
            TurnTerminalStatus::Completed,
            None,
            None,
            None,
        )
        .is_err());
    assert_eq!(flash_b.writes.load(SeqCst), writes_b);
}

#[test]
fn v35_esp_finalize_unified_turn_power_cut_is_all_or_nothing() {
    for (cut, expect_committed) in [
        (Cut::PartialPage, false),
        (Cut::TornSeal, false),
        (Cut::Sealed, true),
    ] {
        let flash = Arc::new(Flash::default());
        let fw = Arc::new(Firmware::default());
        let clock = Arc::new(TestClock(AtomicU64::new(1_800_003_000)));
        let rt = mount(handle(flash.clone(), fw.clone()).unwrap(), clock.clone());
        let key = ConversationKey::new(rt.memory_space_id(), "chat", "cut-fin").unwrap();
        rt.begin_turn(BeginTurnIntent {
            key: key.clone(),
            turn_id: "t-open".into(),
            parent_turn_id: None,
            supersedes_turn_id: None,
            stale_open_turn_policy: StaleOpenTurnPolicy::Reject,
            initial_items: vec![TranscriptItemInput::UserMessage {
                text: "open".into(),
                attachments: Vec::new(),
                steering: false,
                observed_at: 1_800_003_000,
                reply_to_item_id: None,
                actor: None,
                external_content: false,
            }],
            source: v32_source(),
            actor: None,
            mounted_relationship_id: None,
            host_refs: Vec::new(),
            now_secs: 1_800_003_000,
        })
        .unwrap();

        flash.arm(cut);
        assert!(rt
            .finalize_unified_turn(
                BeginTurnIntent {
                    key: key.clone(),
                    turn_id: "t-next".into(),
                    parent_turn_id: None,
                    supersedes_turn_id: None,
                    stale_open_turn_policy: StaleOpenTurnPolicy::AutoInterrupt,
                    initial_items: vec![TranscriptItemInput::UserMessage {
                        text: "next".into(),
                        attachments: Vec::new(),
                        steering: false,
                        observed_at: 1_800_003_010,
                        reply_to_item_id: None,
                        actor: None,
                        external_content: false,
                    }],
                    source: v32_source(),
                    actor: None,
                    mounted_relationship_id: None,
                    host_refs: Vec::new(),
                    now_secs: 1_800_003_010,
                },
                vec![TranscriptItemInput::AssistantMessage {
                    text: "reply".into(),
                    attachments: Vec::new(),
                    settlement: AssistantMessageSettlement::Complete,
                    observed_at: 1_800_003_011,
                    reply_to_item_id: None,
                    actor: None,
                    external_content: false,
                }],
                TurnTerminalStatus::Completed,
                None,
                None,
                None,
            )
            .is_err());

        drop(rt);
        let reopened = mount(handle(flash, fw).unwrap(), clock);
        let meta = reopened.read_conversation_meta(&key).unwrap().unwrap();
        let open_page = reopened
            .read_turn_items_page(&key, "t-open", None, 8, TranscriptReplayView::HostUi)
            .unwrap();
        if expect_committed {
            assert_eq!(meta.active_turn_id, None, "{cut:?}");
            assert_eq!(
                open_page.header.turn_phase,
                TurnPhase::Settled(TurnTerminalStatus::InterruptedByCrash),
                "{cut:?}"
            );
            let next_page = reopened
                .read_turn_items_page(&key, "t-next", None, 8, TranscriptReplayView::HostUi)
                .unwrap();
            assert_eq!(
                next_page.header.turn_phase,
                TurnPhase::Settled(TurnTerminalStatus::Completed),
                "{cut:?}"
            );
        } else {
            assert_eq!(meta.active_turn_id.as_deref(), Some("t-open"), "{cut:?}");
            assert_eq!(open_page.header.turn_phase, TurnPhase::Open, "{cut:?}");
            assert!(reopened
                .read_turn_items_page(&key, "t-next", None, 8, TranscriptReplayView::HostUi)
                .is_err());
        }
    }
}
