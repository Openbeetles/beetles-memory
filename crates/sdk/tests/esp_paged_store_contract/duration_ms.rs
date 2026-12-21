use super::*;

fn duration_source() -> MemoryTurnSource {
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

fn read_all_turn_items(
    rt: &MemoryRuntime,
    key: &ConversationKey,
    turn_id: &str,
    view: TranscriptReplayView,
) -> Vec<TranscriptItemRecord> {
    let mut all = Vec::new();
    let mut cursor = None;
    loop {
        let page = rt
            .read_turn_items_page(key, turn_id, cursor.as_ref(), 16, view)
            .unwrap();
        all.extend(page.items_page.items);
        if !page.items_page.has_more {
            break;
        }
        cursor = page.items_page.next_item_cursor;
        assert!(cursor.is_some());
    }
    all
}

#[test]
fn esp_tool_result_duration_ms_round_trips_and_clears_on_mask_and_delete_raw() {
    let flash = Arc::new(Flash::default());
    let fw = Arc::new(Firmware::default());
    let rt = runtime(flash.clone(), fw.clone());
    let key = ConversationKey::new(rt.memory_space_id(), "chat", "v35-duration-esp").unwrap();

    rt.begin_turn(BeginTurnIntent {
        key: key.clone(),
        turn_id: "turn-dur".into(),
        parent_turn_id: None,
        supersedes_turn_id: None,
        stale_open_turn_policy: StaleOpenTurnPolicy::Reject,
        initial_items: vec![
            TranscriptItemInput::UserMessage {
                text: "measure sensor".into(),
                attachments: Vec::new(),
                steering: false,
                observed_at: 1_800_000_010,
                reply_to_item_id: None,
                actor: None,
                external_content: false,
            },
            TranscriptItemInput::ToolCall {
                call_id: "call-esp-1".into(),
                tool_name: "read_sensor".into(),
                arguments_json: r#"{"pin":4}"#.into(),
                risk_level: None,
                observed_at: 1_800_000_011,
                reply_to_item_id: None,
                actor: None,
            },
        ],
        source: duration_source(),
        actor: None,
        mounted_relationship_id: None,
        host_refs: Vec::new(),
        now_secs: 1_800_000_011,
    })
    .unwrap();

    let appended = rt
        .append_turn_items(AppendTurnItemsIntent {
            key: key.clone(),
            turn_id: "turn-dur".into(),
            append_op_id: "op-dur-1".into(),
            items: vec![
                TranscriptItemInput::ToolResult {
                    call_id: "call-esp-1".into(),
                    tool_name: "read_sensor".into(),
                    outcome: ToolResultOutcome::Succeeded,
                    summary: "temp 23C".into(),
                    output: "23.0".into(),
                    exit_code: Some(0),
                    duration_ms: Some(1234),
                    external_content: false,
                    external_spill_hint: None,
                    observed_at: 1_800_000_012,
                    reply_to_item_id: None,
                    actor: None,
                },
                TranscriptItemInput::AssistantMessage {
                    text: "Temperature is 23C.".into(),
                    attachments: Vec::new(),
                    settlement: AssistantMessageSettlement::Complete,
                    observed_at: 1_800_000_013,
                    reply_to_item_id: None,
                    actor: None,
                    external_content: false,
                },
            ],
            perception_source_uses: Vec::new(),
            external_content_manifest: None,
            now_secs: 1_800_000_013,
        })
        .unwrap();
    let result_item_id = appended.items[0].item_id.clone();

    rt.finish_turn(
        FinishTurnIntent {
            key: key.clone(),
            turn_id: "turn-dur".into(),
            terminal_status: TurnTerminalStatus::Completed,
            execution_observation: None,
            learning_input: None,
            selection_receipt_id: None,
            now_secs: 1_800_000_014,
        },
        None,
    )
    .unwrap();
    drop(rt);

    // Reopen from flash and verify lossless duration_ms across ESP-enabled replay views.
    let rt = runtime(flash.clone(), fw.clone());
    for view in [
        TranscriptReplayView::HostUi,
        TranscriptReplayView::ModelContext,
    ] {
        let items = read_all_turn_items(&rt, &key, "turn-dur", view);
        let found = items
            .iter()
            .find(|it| it.item_id == result_item_id)
            .expect("tool result present");
        match &found.payload {
            TranscriptItemPayload::ToolResult(body) => {
                assert_eq!(body.duration_ms, Some(1234), "view={view:?}");
            }
            other => panic!("expected ToolResult, got {other:?}"),
        }
    }

    // Mask item and verify duration_ms is cleared on HostUi and hidden from ModelContext.
    rt.transition_transcript_lifecycle(
        &key,
        &TranscriptLifecycleGranularity::Item {
            turn_id: "turn-dur".into(),
            item_id: result_item_id.clone(),
        },
        TranscriptLifecycleTransition::Mask,
    )
    .unwrap();
    let masked_host = read_all_turn_items(&rt, &key, "turn-dur", TranscriptReplayView::HostUi);
    let found = masked_host
        .iter()
        .find(|it| it.item_id == result_item_id)
        .expect("masked tool result present");
    match &found.payload {
        TranscriptItemPayload::ToolResult(body) => assert_eq!(body.duration_ms, None),
        other => panic!("expected ToolResult, got {other:?}"),
    }
    let masked_model =
        read_all_turn_items(&rt, &key, "turn-dur", TranscriptReplayView::ModelContext);
    assert!(masked_model.iter().all(|it| it.item_id != result_item_id));

    // DeleteRaw item, reopen from flash, and verify persisted tombstone cleared duration_ms.
    rt.transition_transcript_lifecycle(
        &key,
        &TranscriptLifecycleGranularity::Item {
            turn_id: "turn-dur".into(),
            item_id: result_item_id.clone(),
        },
        TranscriptLifecycleTransition::DeleteRaw,
    )
    .unwrap();
    drop(rt);

    let rt = runtime(flash, fw);
    let items = read_all_turn_items(&rt, &key, "turn-dur", TranscriptReplayView::HostUi);
    let tombstoned = items
        .iter()
        .find(|it| it.item_id == result_item_id)
        .expect("tombstone present");
    match &tombstoned.payload {
        TranscriptItemPayload::ToolResult(body) => assert_eq!(body.duration_ms, None),
        other => panic!("expected ToolResult, got {other:?}"),
    }
}
