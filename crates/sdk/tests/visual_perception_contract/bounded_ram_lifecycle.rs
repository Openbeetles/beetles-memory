use super::*;
use bm_core::memory::IngressKind;
use bm_sdk::{
    AppendTurnItemsIntent, AssistantMessageSettlement, BeginTurnIntent, CreateConversationIntent,
    FinishTurnIntent, MemoryClock, MemoryTurnBatchFinalizeItem, MemoryTurnBatchFinalizeRequest,
    MemoryTurnProtocol, MemoryTurnSource, StaleOpenTurnPolicy, TranscriptItemInput,
    TurnTerminalStatus,
};
use std::sync::atomic::AtomicU64;

struct StepClock(Arc<AtomicU64>);
impl MemoryClock for StepClock {
    fn now_secs(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn clocked_runtime(store: bm_sdk::MemoryStoreHandle, clock: Arc<AtomicU64>) -> MemoryRuntime {
    let rt = MemoryRuntime::builder()
        .identity(MemoryIdentity::new("agent-main", "owner-default").unwrap())
        .subject_id("subject-default")
        .scoped_runtime(visual_scope())
        .scope(MemoryScope::new("llm.gateway", "chat-a").unwrap())
        .store(store)
        .clock(Arc::new(StepClock(clock)))
        .capability_policy(MemoryCapabilityPolicy::strict_profile())
        .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
        .audit_sink(Arc::new(NoopMemoryAuditSink))
        .build()
        .unwrap();
    rt.refresh_runtime_resource_snapshot().unwrap();
    rt
}

fn register_camera(runtime: &MemoryRuntime) -> PerceptionHostHandle {
    let host = runtime
        .register_perception_host("host-a", Some("cam-1".into()))
        .unwrap();
    runtime
        .update_perception_capability(
            &host,
            PerceptionCapabilitySnapshot {
                host_id: "host-a".into(),
                device_id: "cam-1".into(),
                sensor_id: "camera".into(),
                tool_id: "cam.capture".into(),
                tool_registry_revision: 1,
                authorization_generation: 1,
                state: PerceptionCapabilityState::Available,
                unavailable_reason: None,
                visual_forms: vec![VisualCaptureForm::Image],
            },
        )
        .unwrap();
    host
}

fn submit_camera_turn(
    runtime: &MemoryRuntime,
    host: &PerceptionHostHandle,
    turn_id: &str,
    source_id: &str,
    retention: PerceptionRetentionCeiling,
) -> bm_sdk::ProviderVisualDeliveryPacket {
    let key = source_key(Some("cam-1"), source_id);
    let input = visual_input(
        &format!("input-{turn_id}"),
        turn_id,
        key,
        PerceptionSourceKind::HostVisualObservation,
        PerceptionSourceRef::Sensor {
            sensor_id: "camera".into(),
        },
        None,
    );
    let input = if retention == PerceptionRetentionCeiling::CurrentTurn {
        input
    } else {
        authorized_input(runtime, host, input, retention)
    };
    runtime
        .submit_visual_input(
            host,
            input,
            retention,
            VisualTurnPosition::BeforeFirstAssistant,
            None,
        )
        .unwrap();
    runtime
        .append_visual_delivery(host, turn_id, 0)
        .unwrap()
        .expect("visual packet")
}

fn empty_manifest(tag: &[u8]) -> TranscriptExternalContentManifestV1 {
    TranscriptExternalContentManifestV1 {
        completeness: ExternalContentCompletenessV1::HostAttestedComplete,
        request_sha256: vec![format!("sha256:{:x}", Sha256::digest(tag))],
        uses: Vec::new(),
    }
}

#[test]
fn plain_text_and_visual_long_run_exceeding_max_tracked_turns_zero_dos() {
    let store = empty_store_platform(support::host_test_profile());
    let runtime = runtime(store);
    let host = register_camera(&runtime);

    // >1,024 plain-text project() calls must never write empty replay receipts or exhaust RAM.
    for i in 0..1_060u32 {
        let turn_id = format!("plain-long-run-{i:04}");
        runtime
            .project(MemoryProjectionRequest {
                binding: ProceduralProjectionBindingV1::Turn { turn_id },
                temporal_operation: MemoryRecallTemporalOperation::Current,
                user_query: "普通文本对话".into(),
                system_max_len: 4_096,
                recent_messages_limit: 2,
                pressure: PressureLevel::Normal,
                mode_input: RuntimeLifecycleModeInput::default(),
                structured_query_facets: Vec::new(),
                tool_registry_refs: Vec::new(),
            })
            .unwrap();
    }

    // >300 visual open/settle cycles must never exhaust tracked turn capacity.
    for i in 0..300u32 {
        let turn_id = format!("visual-long-run-{i:04}");
        let packet = submit_camera_turn(
            &runtime,
            &host,
            &turn_id,
            &format!("cam-long-{i:04}"),
            PerceptionRetentionCeiling::CurrentTurn,
        );
        let delivered = receipt(&packet, true);
        runtime.attest_visual_delivery(&host, delivered).unwrap();
        runtime
            .finalize_turn(turn(&turn_id, &["看到了。"]))
            .unwrap();
    }
}

#[test]
fn abandoned_open_visual_and_ephemeral_replay_evicted_by_ttl_fail_closed_against_empty_manifest() {
    // Part A: Abandoned open DurableSemantic visual turn (never finalized before TTL).
    {
        let clock = Arc::new(AtomicU64::new(now_unix_secs()));
        let store = empty_store_platform(support::host_test_profile());
        let runtime = clocked_runtime(store.clone(), clock.clone());
        let host = register_camera(&runtime);

        let open_turn = "turn-abandoned-open";
        let packet = submit_camera_turn(
            &runtime,
            &host,
            open_turn,
            "cam-abandoned",
            PerceptionRetentionCeiling::DurableSemantic,
        );
        let delivered = receipt(&packet, true);
        runtime.attest_visual_delivery(&host, delivered).unwrap();

        // Advance past turn_state_ttl_secs (1800s) and trigger TTL pruning for all 5 per-turn maps.
        clock.fetch_add(1_900, Ordering::SeqCst);
        runtime.refresh_runtime_resource_snapshot().unwrap();
        let _ = runtime.current_visual_views().unwrap();

        // Forging an empty HostAttestedComplete manifest for the evicted open visual turn must fail closed!
        runtime
            .submit_turn_external_content_manifest(&host, open_turn, empty_manifest(b"forged-open"))
            .unwrap();
        let req_open = turn(open_turn, &["试图绕过持久化的视觉回复。"]);
        runtime.finalize_turn(req_open.clone()).unwrap();
        let open_key =
            ConversationKey::from_delta(runtime.memory_space_id(), &req_open.turn).unwrap();
        assert!(
            store
                .replay_harness()
                .conversation_transcript_store()
                .get_turn(&open_key, runtime.subject_id(), open_turn)
                .unwrap()
                .is_none(),
            "abandoned open visual turn evicted from RAM must fail closed via persisted taint"
        );
    }

    // Part B: EphemeralSession visual turn + subsequent turn projecting ephemeral context
    // (which folds ephemeral_source_keys into one deterministic CurrentTurn Store taint record).
    // Isolated onto a fresh Store so Part A's persisted session taint does not downgrade eph_seed.
    {
        let clock = Arc::new(AtomicU64::new(now_unix_secs()));
        let store = empty_store_platform(support::host_test_profile());
        let runtime = clocked_runtime(store.clone(), clock.clone());
        let host = register_camera(&runtime);

        let eph_seed = "turn-ephemeral-seed";
        let eph_packet = submit_camera_turn(
            &runtime,
            &host,
            eph_seed,
            "cam-ephemeral",
            PerceptionRetentionCeiling::EphemeralSession,
        );
        runtime
            .attest_visual_delivery(&host, receipt(&eph_packet, true))
            .unwrap();
        runtime
            .finalize_turn(turn(eph_seed, &["临时画面已看到。"]))
            .unwrap();

        let eph_replay = "turn-ephemeral-replay";
        let projected = runtime
            .project(MemoryProjectionRequest {
                binding: ProceduralProjectionBindingV1::Turn {
                    turn_id: eph_replay.into(),
                },
                temporal_operation: MemoryRecallTemporalOperation::Current,
                user_query: "刚才临时画面里有什么？".into(),
                system_max_len: 12_000,
                recent_messages_limit: 4,
                pressure: PressureLevel::Normal,
                mode_input: RuntimeLifecycleModeInput::default(),
                structured_query_facets: Vec::new(),
                tool_registry_refs: Vec::new(),
            })
            .unwrap();
        assert!(
            projected
                .provider_payload()
                .recent_messages()
                .iter()
                .any(|message| message.message_id.starts_with("visual-ephemeral:")),
            "ephemeral replay turn must receive visual-ephemeral context before TTL eviction"
        );

        // Advance past turn_state_ttl_secs (1800s) and trigger TTL pruning for all 5 per-turn maps.
        clock.fetch_add(1_900, Ordering::SeqCst);
        runtime.refresh_runtime_resource_snapshot().unwrap();
        let _ = runtime.current_visual_views().unwrap();

        // Forged empty manifest for the evicted ephemeral replay turn must also fail closed!
        runtime
            .submit_turn_external_content_manifest(&host, eph_replay, empty_manifest(b"forged-eph"))
            .unwrap();
        let req_eph = turn(eph_replay, &["试图持久化临时回放的回复。"]);
        runtime.finalize_turn(req_eph.clone()).unwrap();
        let eph_key =
            ConversationKey::from_delta(runtime.memory_space_id(), &req_eph.turn).unwrap();
        assert!(
            store
                .replay_harness()
                .conversation_transcript_store()
                .get_turn(&eph_key, runtime.subject_id(), eph_replay)
                .unwrap()
                .is_none(),
            "ephemeral visual replay turn evicted from RAM must fail closed via persisted folded taint"
        );
    }
}

#[test]
fn suppressed_turn_after_restart_stays_suppressed_while_unauthorized_source_fails_closed() {
    let clock = Arc::new(AtomicU64::new(now_unix_secs()));
    let store = empty_store_platform(support::host_test_profile());
    let runtime = clocked_runtime(store.clone(), clock.clone());
    let host = register_camera(&runtime);

    // DurableSemantic visual turn finalized WITHOUT host receipt -> suppressed, Store taint
    // monotonically tightened to CurrentTurn, RAM cleared.
    let suppressed_turn = "turn-suppressed-restart";
    let _packet = submit_camera_turn(
        &runtime,
        &host,
        suppressed_turn,
        "cam-suppressed",
        PerceptionRetentionCeiling::DurableSemantic,
    );
    let req = turn(suppressed_turn, &["无回执的受抑回复。"]);
    runtime.finalize_turn(req.clone()).unwrap();
    let key = ConversationKey::from_delta(runtime.memory_space_id(), &req.turn).unwrap();
    assert!(store
        .replay_harness()
        .conversation_transcript_store()
        .get_turn(&key, runtime.subject_id(), suppressed_turn)
        .unwrap()
        .is_none());

    // Simulate full runtime restart / RAM eviction on the same Store.
    drop(runtime);
    clock.fetch_add(10, Ordering::SeqCst);
    let restarted = clocked_runtime(store.clone(), clock.clone());
    let restarted_host = register_camera(&restarted);

    // Late retry / replay on the suppressed turn stays idempotently suppressed (no error, no write).
    restarted.finalize_turn(req.clone()).unwrap();
    assert!(store
        .replay_harness()
        .conversation_transcript_store()
        .get_turn(&key, restarted.subject_id(), suppressed_turn)
        .unwrap()
        .is_none());

    // Unauthorized/revoked source still fails closed when an episode is checked.
    let revoked_turn = "turn-revoked-after-taint";
    let pkt = submit_camera_turn(
        &restarted,
        &restarted_host,
        revoked_turn,
        "cam-revoke-me",
        PerceptionRetentionCeiling::DurableSemantic,
    );
    restarted
        .attest_visual_delivery(&restarted_host, receipt(&pkt, true))
        .unwrap();
    restarted
        .revoke_visual_source(&restarted_host, "cam-revoke-me")
        .unwrap();
    let rev_req = turn(revoked_turn, &["吊销后回复。"]);
    restarted.finalize_turn(rev_req.clone()).unwrap();
    let rev_key = ConversationKey::from_delta(restarted.memory_space_id(), &rev_req.turn).unwrap();
    assert!(
        store
            .replay_harness()
            .conversation_transcript_store()
            .get_turn(&rev_key, restarted.subject_id(), revoked_turn)
            .unwrap()
            .is_none(),
        "revoked source must never persist a durable transcript"
    );
}

#[test]
fn finalize_turn_batch_failure_atomically_rolls_back_all_perception_maps_and_packets() {
    let clock = Arc::new(AtomicU64::new(now_unix_secs()));
    let store = empty_store_platform(support::host_test_profile());
    let runtime = clocked_runtime(store.clone(), clock.clone());
    let host = register_camera(&runtime);

    // Prepare turn-1 with full durable visual delivery + external content manifest.
    let turn1 = "turn-batch-ok";
    let packet1 = submit_camera_turn(
        &runtime,
        &host,
        turn1,
        "cam-batch-1",
        PerceptionRetentionCeiling::DurableSemantic,
    );
    let delivered1 = receipt(&packet1, true);
    runtime
        .attest_visual_delivery(&host, delivered1.clone())
        .unwrap();
    let uses1 = runtime
        .prepare_turn_visual_external_uses(&host, turn1, None)
        .unwrap();
    assert_eq!(uses1.len(), 1);
    runtime
        .submit_turn_external_content_manifest(
            &host,
            turn1,
            TranscriptExternalContentManifestV1 {
                completeness: ExternalContentCompletenessV1::HostAttestedComplete,
                request_sha256: vec![delivered1.final_request_sha256.clone()],
                uses: uses1,
            },
        )
        .unwrap();

    let mut req1 = turn(turn1, &["批内第一回合看到画面。"]);
    req1.turn.external_content_used = true;

    // Second item in batch deliberately fails (empty turn_id rejected inside batch execution).
    let mut bad_req2 = turn("turn-batch-bad", &["坏回合"]);
    bad_req2.turn.turn_id = String::new();

    assert!(
        runtime
            .finalize_turn_batch(MemoryTurnBatchFinalizeRequest {
                items: vec![
                    MemoryTurnBatchFinalizeItem {
                        turn: req1.turn.clone(),
                        learning: req1.learning.clone(),
                    },
                    MemoryTurnBatchFinalizeItem {
                        turn: bad_req2.turn,
                        learning: bad_req2.learning,
                    },
                ],
                pressure: PressureLevel::Normal,
                mode_input: RuntimeLifecycleModeInput::default(),
            })
            .is_err(),
        "batch with invalid second turn must fail atomically"
    );

    // Because PerceptionUndo restored all 5 maps + packets for turn1, standalone finalize_turn
    // succeeds with its visual episode & external content manifest still intact!
    runtime.finalize_turn(req1.clone()).unwrap();
    let key = ConversationKey::from_delta(runtime.memory_space_id(), &req1.turn).unwrap();
    let persisted = store
        .replay_harness()
        .conversation_transcript_store()
        .get_turn(&key, runtime.subject_id(), turn1)
        .unwrap()
        .expect("rolled-back visual turn must still finalize durably after batch failure");
    assert_eq!(persisted.perception_source_uses.len(), 1);
}

#[test]
fn settled_visual_turn_retains_current_visual_views_within_media_ttl_after_taint_cleanup() {
    let clock = Arc::new(AtomicU64::new(now_unix_secs()));
    let store = empty_store_platform(support::host_test_profile());
    let runtime = clocked_runtime(store, clock.clone());
    let host = register_camera(&runtime);

    let turn_id = "turn-view-stays-visible";
    let packet = submit_camera_turn(
        &runtime,
        &host,
        turn_id,
        "cam-view",
        PerceptionRetentionCeiling::DurableSemantic,
    );
    let delivered = receipt(&packet, true);
    runtime
        .attest_visual_delivery(&host, delivered.clone())
        .unwrap();
    let uses = runtime
        .prepare_turn_visual_external_uses(&host, turn_id, None)
        .unwrap();
    runtime
        .submit_turn_external_content_manifest(
            &host,
            turn_id,
            TranscriptExternalContentManifestV1 {
                completeness: ExternalContentCompletenessV1::HostAttestedComplete,
                request_sha256: vec![delivered.final_request_sha256],
                uses,
            },
        )
        .unwrap();
    let mut req = turn(turn_id, &["看到了画面。"]);
    req.turn.external_content_used = true;
    runtime.finalize_turn(req).unwrap();

    // Immediately after settlement (tainted_turns cleared), view must still be visible.
    assert_eq!(runtime.current_visual_views().unwrap().len(), 1);

    // At t + 200s (< 300s media_ttl_secs), view must still be visible.
    clock.fetch_add(200, Ordering::SeqCst);
    runtime.refresh_runtime_resource_snapshot().unwrap();
    assert_eq!(runtime.current_visual_views().unwrap().len(), 1);

    // At t + 305s (>= 300s media_ttl_secs), view expires cleanly.
    clock.fetch_add(105, Ordering::SeqCst);
    runtime.refresh_runtime_resource_snapshot().unwrap();
    assert!(runtime.current_visual_views().unwrap().is_empty());
}

#[test]
fn finalize_turn_batch_suppressed_visual_downgrade_respects_budget_lease_and_rolls_back_on_error() {
    let clock = Arc::new(AtomicU64::new(now_unix_secs()));
    let store = empty_store_platform(support::host_test_profile());
    let runtime = clocked_runtime(store.clone(), clock.clone());
    let host = register_camera(&runtime);

    // Part A: Suppressed DurableSemantic visual turn triggers downgrade inside finalize_turn_batch,
    // then item 2 fails -> both Store taint downgrade and RAM cleanup must roll back atomically.
    let turn1 = "turn-batch-suppressed-rollback";
    let packet1 = submit_camera_turn(
        &runtime,
        &host,
        turn1,
        "cam-batch-sup-1",
        PerceptionRetentionCeiling::DurableSemantic,
    );
    let req1 = turn(turn1, &["批内无回执受抑回合。"]);
    let mut bad_req2 = turn("turn-batch-sup-bad", &["坏回合"]);
    bad_req2.turn.turn_id = String::new();

    assert!(
        runtime
            .finalize_turn_batch(MemoryTurnBatchFinalizeRequest {
                items: vec![
                    MemoryTurnBatchFinalizeItem {
                        turn: req1.turn.clone(),
                        learning: req1.learning.clone(),
                    },
                    MemoryTurnBatchFinalizeItem {
                        turn: bad_req2.turn,
                        learning: bad_req2.learning,
                    },
                ],
                pressure: PressureLevel::Normal,
                mode_input: RuntimeLifecycleModeInput::default(),
            })
            .is_err(),
        "batch with invalid second turn must fail atomically"
    );

    // After rollback, Store taint is still DurableSemantic and RAM state is restored, so attesting
    // delivery + manifest and running standalone finalize_turn persists the visual episode!
    let delivered1 = receipt(&packet1, true);
    runtime
        .attest_visual_delivery(&host, delivered1.clone())
        .unwrap();
    let uses1 = runtime
        .prepare_turn_visual_external_uses(&host, turn1, None)
        .unwrap();
    assert_eq!(uses1.len(), 1);
    runtime
        .submit_turn_external_content_manifest(
            &host,
            turn1,
            TranscriptExternalContentManifestV1 {
                completeness: ExternalContentCompletenessV1::HostAttestedComplete,
                request_sha256: vec![delivered1.final_request_sha256],
                uses: uses1,
            },
        )
        .unwrap();
    let mut req1_durable = req1;
    req1_durable.turn.external_content_used = true;
    runtime.finalize_turn(req1_durable.clone()).unwrap();
    let key1 = ConversationKey::from_delta(runtime.memory_space_id(), &req1_durable.turn).unwrap();
    let persisted1 = store
        .replay_harness()
        .conversation_transcript_store()
        .get_turn(&key1, runtime.subject_id(), turn1)
        .unwrap()
        .expect("rolled-back suppressed turn must still finalize durably once attested");
    assert_eq!(persisted1.perception_source_uses.len(), 1);

    // Part B: Successful 2-item batch where item 1 is a suppressed visual turn triggers
    // downgrade inside active RuntimeBudgetLease without authority mismatch and seals Store taint.
    let turn2 = "turn-batch-suppressed-commit";
    let packet2 = submit_camera_turn(
        &runtime,
        &host,
        turn2,
        "cam-batch-sup-2",
        PerceptionRetentionCeiling::DurableSemantic,
    );
    let req2 = turn(turn2, &["批内受抑提交。"]);
    let plain_req = turn("turn-batch-plain-ok", &["纯文本正常提交。"]);
    runtime
        .finalize_turn_batch(MemoryTurnBatchFinalizeRequest {
            items: vec![
                MemoryTurnBatchFinalizeItem {
                    turn: req2.turn,
                    learning: req2.learning,
                },
                MemoryTurnBatchFinalizeItem {
                    turn: plain_req.turn,
                    learning: plain_req.learning,
                },
            ],
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
        })
        .unwrap();

    // Late receipt within media TTL cannot resurrect DurableSemantic after committed batch downgrade.
    let late_pkt2 = runtime
        .append_visual_delivery(&host, turn2, 0)
        .unwrap()
        .unwrap_or(packet2);
    runtime
        .attest_visual_delivery(&host, receipt(&late_pkt2, true))
        .unwrap();
    assert!(
        runtime
            .prepare_turn_visual_external_uses(&host, turn2, None)
            .unwrap()
            .is_empty(),
        "committed batch downgrade must prevent late receipt resurrection"
    );
}

#[test]
fn unified_transcript_finish_and_auto_interrupt_downgrade_visual_taint_against_late_receipt() {
    let clock = Arc::new(AtomicU64::new(now_unix_secs()));
    let store = empty_store_platform(support::host_test_profile());
    let runtime = clocked_runtime(store, clock.clone());
    let host = register_camera(&runtime);
    let key = ConversationKey::new(runtime.memory_space_id(), "llm.gateway", "chat-a").unwrap();
    let v32_source = || MemoryTurnSource {
        ingress: IngressKind::User,
        channel: "llm.gateway".into(),
        provider: Some("native".into()),
        protocol: MemoryTurnProtocol::Native,
        endpoint: None,
        model_alias: None,
        model_resolved: None,
        request_id: Some("req-visual-u32".into()),
        client_conversation_hint: None,
    };
    runtime
        .create_conversation(CreateConversationIntent {
            key: key.clone(),
            title: Some("视觉统一会话".into()),
            external_thread_id: None,
            now_secs: 0,
        })
        .unwrap();

    // Sub-case A: finish_turn settles a suppressed unattested visual turn -> Store taint downgraded.
    let t1 = "u32-suppressed-finish";
    runtime
        .begin_turn(BeginTurnIntent {
            key: key.clone(),
            turn_id: t1.into(),
            initial_items: vec![TranscriptItemInput::UserMessage {
                text: "看看摄像头".into(),
                attachments: Vec::new(),
                steering: false,
                observed_at: clock.load(Ordering::SeqCst),
                reply_to_item_id: None,
                actor: None,
                external_content: false,
            }],
            stale_open_turn_policy: StaleOpenTurnPolicy::Reject,
            parent_turn_id: None,
            supersedes_turn_id: None,
            actor: None,
            source: v32_source(),
            mounted_relationship_id: None,
            host_refs: Vec::new(),
            now_secs: 0,
        })
        .unwrap();
    let _pkt1 = submit_camera_turn(
        &runtime,
        &host,
        t1,
        "cam-u32-finish",
        PerceptionRetentionCeiling::DurableSemantic,
    );
    runtime
        .append_turn_items(AppendTurnItemsIntent {
            key: key.clone(),
            turn_id: t1.into(),
            append_op_id: "op-u32-1".into(),
            items: vec![TranscriptItemInput::AssistantMessage {
                text: "无回执视觉回复".into(),
                attachments: Vec::new(),
                settlement: AssistantMessageSettlement::Complete,
                observed_at: clock.load(Ordering::SeqCst),
                reply_to_item_id: None,
                actor: None,
                external_content: false,
            }],
            perception_source_uses: Vec::new(),
            external_content_manifest: None,
            now_secs: 0,
        })
        .unwrap();
    runtime
        .finish_turn(
            FinishTurnIntent {
                key: key.clone(),
                turn_id: t1.into(),
                terminal_status: TurnTerminalStatus::Completed,
                execution_observation: None,
                learning_input: None,
                selection_receipt_id: None,
                now_secs: 0,
            },
            None,
        )
        .unwrap();
    let late_pkt1 = runtime
        .append_visual_delivery(&host, t1, 0)
        .unwrap()
        .expect("active visual still within media TTL");
    runtime
        .attest_visual_delivery(&host, receipt(&late_pkt1, true))
        .unwrap();
    assert!(
        runtime
            .prepare_turn_visual_external_uses(&host, t1, None)
            .unwrap()
            .is_empty(),
        "finish_turn must downgrade unattested visual taint so late receipt cannot resurrect it"
    );

    // Sub-case B: finalize_unified_turn with AutoInterrupt settles stale open visual turn ->
    // stale turn's Store taint must also be downgraded against late receipts.
    let stale = "u32-stale-visual";
    runtime
        .begin_turn(BeginTurnIntent {
            key: key.clone(),
            turn_id: stale.into(),
            initial_items: vec![TranscriptItemInput::UserMessage {
                text: "再看一眼".into(),
                attachments: Vec::new(),
                steering: false,
                observed_at: clock.load(Ordering::SeqCst),
                reply_to_item_id: None,
                actor: None,
                external_content: false,
            }],
            stale_open_turn_policy: StaleOpenTurnPolicy::Reject,
            parent_turn_id: None,
            supersedes_turn_id: None,
            actor: None,
            source: v32_source(),
            mounted_relationship_id: None,
            host_refs: Vec::new(),
            now_secs: 0,
        })
        .unwrap();
    let _pkt_stale = submit_camera_turn(
        &runtime,
        &host,
        stale,
        "cam-u32-stale",
        PerceptionRetentionCeiling::DurableSemantic,
    );
    runtime
        .finalize_unified_turn(
            BeginTurnIntent {
                key: key.clone(),
                turn_id: "u32-next-atomic".into(),
                initial_items: vec![TranscriptItemInput::UserMessage {
                    text: "新回合自动中断旧回合".into(),
                    attachments: Vec::new(),
                    steering: false,
                    observed_at: clock.load(Ordering::SeqCst),
                    reply_to_item_id: None,
                    actor: None,
                    external_content: false,
                }],
                stale_open_turn_policy: StaleOpenTurnPolicy::AutoInterrupt,
                parent_turn_id: None,
                supersedes_turn_id: None,
                actor: None,
                source: v32_source(),
                mounted_relationship_id: None,
                host_refs: Vec::new(),
                now_secs: 0,
            },
            vec![TranscriptItemInput::AssistantMessage {
                text: "好的，已开启新回合。".into(),
                attachments: Vec::new(),
                settlement: AssistantMessageSettlement::Complete,
                observed_at: clock.load(Ordering::SeqCst),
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
    let late_stale_pkt = runtime
        .append_visual_delivery(&host, stale, 0)
        .unwrap()
        .expect("stale active visual still within media TTL");
    runtime
        .attest_visual_delivery(&host, receipt(&late_stale_pkt, true))
        .unwrap();
    assert!(
        runtime
            .prepare_turn_visual_external_uses(&host, stale, None)
            .unwrap()
            .is_empty(),
        "finalize_unified_turn auto-interrupt must downgrade stale visual taint against late receipt"
    );

    // Sub-case C: settling a colliding turn_id on a DIFFERENT conversation must not touch
    // chat-a's persisted visual taint or live RAM visual state.
    let live_turn = "u32-cross-conv-shared-id";
    let pkt_live = submit_camera_turn(
        &runtime,
        &host,
        live_turn,
        "cam-cross-conv",
        PerceptionRetentionCeiling::DurableSemantic,
    );
    let other_key = ConversationKey::new(
        runtime.memory_space_id().to_string(),
        "llm.gateway",
        "chat-other",
    )
    .unwrap();
    runtime
        .finalize_unified_turn(
            BeginTurnIntent {
                key: other_key,
                turn_id: live_turn.into(),
                initial_items: vec![TranscriptItemInput::UserMessage {
                    text: "另一个会话的纯文本回合".into(),
                    attachments: Vec::new(),
                    steering: false,
                    observed_at: clock.load(Ordering::SeqCst),
                    reply_to_item_id: None,
                    actor: None,
                    external_content: false,
                }],
                stale_open_turn_policy: StaleOpenTurnPolicy::Reject,
                parent_turn_id: None,
                supersedes_turn_id: None,
                actor: None,
                source: v32_source(),
                mounted_relationship_id: None,
                host_refs: Vec::new(),
                now_secs: 0,
            },
            vec![TranscriptItemInput::AssistantMessage {
                text: "已收到".into(),
                attachments: Vec::new(),
                settlement: AssistantMessageSettlement::Complete,
                observed_at: clock.load(Ordering::SeqCst),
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
    runtime
        .attest_visual_delivery(&host, receipt(&pkt_live, true))
        .unwrap();
    let uses = runtime
        .prepare_turn_visual_external_uses(&host, live_turn, None)
        .unwrap();
    assert_eq!(
        uses.len(),
        1,
        "settling colliding turn_id on another conversation must preserve chat-a's live visual taint and packet"
    );
}
