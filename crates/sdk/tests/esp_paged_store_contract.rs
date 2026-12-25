#![cfg(any(
    feature = "profile-esp-embedded-sdk",
    feature = "profile-esp-standalone-memory"
))]

#[path = "support/allocation.rs"]
mod allocation;
#[path = "esp_paged_store_contract/authority.rs"]
mod authority;
#[path = "esp_paged_store_contract/catalog_preview.rs"]
mod catalog_preview;
#[path = "esp_paged_store_contract/compaction.rs"]
mod compaction;
#[path = "esp_paged_store_contract/duration_ms.rs"]
mod duration_ms;
#[path = "esp_paged_store_contract/flash.rs"]
mod flash;
#[path = "esp_paged_store_contract/isolation.rs"]
mod isolation;
#[path = "esp_paged_store_contract/learning.rs"]
mod learning;
#[path = "esp_paged_store_contract/schema.rs"]
mod schema;
#[path = "esp_paged_store_contract/unified_transcript.rs"]
mod unified_transcript;

use bm_sdk::*;
use flash::{Cut, Firmware, Flash};
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
use std::sync::Arc;

fn profile() -> ProfileId {
    #[cfg(feature = "profile-esp-embedded-sdk")]
    {
        ProfileId::EspEmbeddedSdk
    }
    #[cfg(feature = "profile-esp-standalone-memory")]
    {
        ProfileId::EspStandaloneMemory
    }
}

fn handle(flash: Arc<Flash>, probe: Arc<Firmware>) -> Result<MemoryStoreHandle> {
    let config = StoreBackendConfig::embedded_persistent("/esp-paged-test", profile())
        .unwrap()
        .with_embedded_storage_io(flash);
    MemoryStoreHandle::open_with_firmware_resource_probe(config, probe)
}
struct TestClock(AtomicU64);
impl MemoryClock for TestClock {
    fn now_secs(&self) -> u64 {
        self.0.load(SeqCst)
    }
}
fn runtime(flash: Arc<Flash>, probe: Arc<Firmware>) -> MemoryRuntime {
    mount(
        handle(flash, probe).unwrap(),
        Arc::new(TestClock(AtomicU64::new(1_800_000_001))),
    )
}
fn mount(store: MemoryStoreHandle, clock: Arc<TestClock>) -> MemoryRuntime {
    MemoryRuntime::builder()
        .identity(MemoryIdentity::new("agent", "owner").unwrap())
        .scope(
            MemoryScope::new("chat", "test")
                .unwrap()
                .with_conversation_id("long")
                .unwrap(),
        )
        .clock(clock)
        .store(store)
        .build()
        .unwrap()
}

#[test]
fn graph_inspection_is_not_advertised_as_an_empty_graph_on_compact() {
    let rt = runtime(Arc::new(Flash::default()), Arc::new(Firmware::default()));
    let error = rt
        .list_memory_graph(MemoryGraphListRequest {
            filter: MemoryGraphListFilter::default(),
            view: MemoryGraphInspectView::HostUi,
            limit: 1,
            cursor: None,
        })
        .unwrap_err();
    assert!(matches!(
        error.stage(),
        "memory_graph.list" | "memory_capability_gate"
    ));
}

fn turn(runtime: &MemoryRuntime, conversation: &str, sequence: usize) -> MemoryTurnFinalizeRequest {
    MemoryTurnFinalizeRequest {
        turn: CanonicalTurnDelta {
            turn_id: format!("id-{:03}", (sequence * 173) % 307),
            conversation: ConversationScope {
                channel: "chat".into(),
                chat_id: "test".into(),
                conversation_id: Some(conversation.into()),
            },
            subject: runtime.subject_id().into(),
            delivery_status: MemoryTurnDeliveryStatus::Delivered,
            source: MemoryTurnSource {
                ingress: IngressKind::User,
                channel: "chat".into(),
                provider: None,
                protocol: MemoryTurnProtocol::OllamaChat,
                endpoint: None,
                model_alias: None,
                model_resolved: None,
                request_id: None,
                client_conversation_hint: None,
            },
            actor: None,
            input_messages: vec![TranscriptInputMessage::user(format!("input {sequence}"))],
            assistant_messages: vec![TranscriptAssistantMessage::complete(
                TranscriptInputMessage::assistant(format!("output {sequence}")),
            )],
            tool_observations: Vec::new(),
            external_content_used: false,
            candidate_ids: Vec::new(),
        },
        learning: PostTurnLearningInputV3::empty(),
        pressure: PressureLevel::Normal,
        mode_input: RuntimeLifecycleModeInput::default(),
    }
}

#[test]
fn public_compact_single_and_batch_keep_301_sequences_and_list_all_65_conversations() {
    let flash = Arc::new(Flash::default());
    let firmware = Arc::new(Firmware::default());
    let clock = Arc::new(TestClock(AtomicU64::new(1_800_000_001)));
    let rt = mount(
        handle(flash.clone(), firmware.clone()).unwrap(),
        clock.clone(),
    );
    let mut sequence = 1;
    while sequence <= 301 {
        clock
            .0
            .store(1_800_000_001 + ((sequence * 97) % 307) as u64, SeqCst);
        let request = turn(&rt, "long", sequence);
        if sequence % 3 == 2 && sequence < 301 {
            let batch = MemoryTurnBatchFinalizeRequest {
                items: [request, turn(&rt, "long", sequence + 1)]
                    .into_iter()
                    .map(|r| MemoryTurnBatchFinalizeItem {
                        turn: r.turn,
                        learning: r.learning,
                    })
                    .collect(),
                pressure: PressureLevel::Normal,
                mode_input: RuntimeLifecycleModeInput::default(),
            };
            let report = rt
                .finalize_turn_batch(batch)
                .unwrap_or_else(|e| panic!("batch {sequence}: {e}"));
            assert_eq!(report.committed_count, 2);
            assert_eq!(
                report
                    .turn_reports
                    .into_iter()
                    .map(|t| t.sequence)
                    .collect::<Vec<_>>(),
                vec![sequence as u64, sequence as u64 + 1]
            );
            sequence += 1;
        } else {
            let result = rt
                .finalize_turn(request)
                .unwrap_or_else(|e| panic!("single {sequence}: {e}"));
            assert_eq!(result.transcript_commit.unwrap().sequence, sequence as u64);
            let window = bm_core::memory::MAX_SESSION_ENTRIES;
            assert_eq!(
                result.session_commit.before_count,
                ((sequence - 1) * 2).min(window)
            );
            assert_eq!(
                result.session_commit.after_count,
                (sequence * 2).min(window)
            );
        }
        sequence += 1;
    }
    for conversation in 1..=64 {
        rt.finalize_turn(turn(&rt, &format!("s{conversation:02}"), 1))
            .unwrap();
    }
    let before_retry = flash.writes.load(SeqCst);
    let repeated = rt.finalize_turn(turn(&rt, "long", 1)).unwrap();
    assert_eq!(repeated.transcript_commit.unwrap().sequence, 1);
    assert!(!repeated.lifecycle_report.changed);
    assert_eq!(
        repeated.session_commit.before_count,
        bm_core::memory::MAX_SESSION_ENTRIES
    );
    assert_eq!(
        repeated.session_commit.after_count,
        repeated.session_commit.before_count
    );
    assert!(repeated.session_commit.committed_messages.is_empty());
    let mut conflicting = turn(&rt, "long", 1);
    conflicting.turn.input_messages[0].content = "unrelated".into();
    assert_eq!(
        rt.finalize_turn(conflicting).err().unwrap().stage(),
        "memory_write_transaction"
    );
    assert_eq!(flash.writes.load(SeqCst), before_retry);
    let recent = project(&rt, 2);
    assert_eq!(recent, vec!["input 301", "output 301"]);
    let expired = replay(&rt, "long", 1, None).next_cursor.unwrap();
    clock.0.fetch_add(7_776_001, SeqCst);
    drop(rt);
    firmware.available.store(0, SeqCst);
    let writes = flash.writes.load(SeqCst);
    let lists = flash.enumerations.load(SeqCst);
    flash.reads.store(0, SeqCst);
    flash.reads_bytes.store(0, SeqCst);
    let store = handle(flash.clone(), firmware.clone()).unwrap();
    assert_eq!(
        store.open_report().mount_mode,
        StoreMountMode::ReadOnlyCapacity
    );
    assert!(store.open_report().open_event_id.is_none());
    assert!(flash.reads.load(SeqCst) <= 4);
    assert!(flash.reads_bytes.load(SeqCst) <= 8192 + 4096 + 256);
    let rt = mount(store, clock.clone());
    let stale = rt
        .replay_transcript(MemoryTranscriptReplayRequest {
            memory_space_id: rt.memory_space_id().into(),
            channel_id: "chat".into(),
            conversation_id: "long".into(),
            limit: 1,
            cursor: Some(expired),
            view: TranscriptReplayView::HostUi,
        })
        .err()
        .unwrap();
    assert_eq!(stale.stage(), "conversation_transcript_query_cursor_stale");
    assert_eq!(flash.writes.load(SeqCst), writes);
    assert_eq!(flash.enumerations.load(SeqCst), lists);

    let mut cursor = None;
    let mut catalog = std::collections::BTreeSet::new();
    loop {
        let page = rt
            .list_conversations(MemoryConversationListRequest {
                channel_id: Some("chat".into()),
                lifecycle: TranscriptCatalogLifecycle::ActiveAndArchived,
                limit: 7,
                cursor,
                view: TranscriptReplayView::HostUi,
            })
            .unwrap()
            .page;
        for entry in page.conversations {
            assert!(catalog.insert(entry.key.conversation_id));
        }
        match page.next_cursor {
            Some(next) => cursor = Some(next),
            None => break,
        }
    }
    assert_eq!(catalog.len(), 65);
    for id in catalog.iter().filter(|id| id.as_str() != "long") {
        let page = rt
            .export_transcript(MemoryTranscriptExportRequest {
                memory_space_id: rt.memory_space_id().into(),
                channel_id: "chat".into(),
                conversation_id: id.clone(),
                limit: 1,
                cursor: None,
            })
            .unwrap();
        assert_eq!(page.slice.turns.len(), 1);
        assert!(!page.has_more);
    }
    let mut cursor = None;
    let mut replayed = Vec::new();
    loop {
        let page = replay(&rt, "long", 11, cursor);
        replayed.extend(page.slice.turns.into_iter().map(|t| t.sequence));
        if page.next_cursor.is_none() {
            break;
        }
        cursor = page.next_cursor;
    }
    assert_eq!(replayed, (1..=301).collect::<Vec<_>>());
    assert_eq!(flash.writes.load(SeqCst), writes);
    let mut cursor = None;
    let mut sequences = Vec::new();
    loop {
        let page = rt
            .export_transcript(MemoryTranscriptExportRequest {
                memory_space_id: rt.memory_space_id().into(),
                channel_id: "chat".into(),
                conversation_id: "long".into(),
                limit: 9,
                cursor,
            })
            .unwrap();
        assert_eq!(page.slice.view, TranscriptReplayView::Export);
        sequences.extend(page.slice.turns.into_iter().map(|turn| turn.sequence));
        match page.next_cursor {
            Some(next) => cursor = Some(next),
            None => break,
        }
    }
    assert_eq!(sequences, (1..=301).collect::<Vec<_>>());
    assert_eq!(flash.writes.load(SeqCst), writes);
    drop(rt);
    firmware.available.store(flash.remaining(), SeqCst);
    let rt = mount(
        handle(flash.clone(), firmware.clone()).unwrap(),
        clock.clone(),
    );
    let old = replay(&rt, "long", 300, None).next_cursor.unwrap();
    let masked = transition(&rt, TranscriptLifecycleTransition::Mask, None);
    assert_eq!(masked.transcript.affected_turns, 301);
    assert!(replay(&rt, "long", 64, None).slice.turns.is_empty());
    let denied = rt
        .replay_transcript(MemoryTranscriptReplayRequest {
            memory_space_id: rt.memory_space_id().into(),
            channel_id: "chat".into(),
            conversation_id: "long".into(),
            limit: 300,
            cursor: Some(old),
            view: TranscriptReplayView::HostUi,
        })
        .err()
        .unwrap();
    assert_eq!(denied.stage(), "conversation_transcript_query_cursor_stale");
    let deleted = transition(&rt, TranscriptLifecycleTransition::DeleteRaw, None);
    assert_eq!(deleted.transcript.deferred_raw_reclamation_turns, Some(301));
    drop(rt);
    let rt = mount(handle(flash.clone(), firmware.clone()).unwrap(), clock);
    assert!(project(&rt, 8).is_empty());
    assert!(replay(&rt, "long", 64, None).next_cursor.is_none());
    rt.finalize_turn(turn(&rt, "long", 302)).unwrap();
    assert_eq!(replay(&rt, "long", 1, None).slice.turns[0].sequence, 302);
}

fn replay(
    rt: &MemoryRuntime,
    conversation: &str,
    limit: usize,
    cursor: Option<String>,
) -> MemoryTranscriptReplayReport {
    rt.replay_transcript(MemoryTranscriptReplayRequest {
        memory_space_id: rt.memory_space_id().into(),
        channel_id: "chat".into(),
        conversation_id: conversation.into(),
        limit,
        cursor,
        view: TranscriptReplayView::HostUi,
    })
    .unwrap()
}
fn project(rt: &MemoryRuntime, limit: usize) -> Vec<String> {
    let projection = rt
        .project(MemoryProjectionRequest {
            binding: ProceduralProjectionBindingV1::Preview,
            temporal_operation: MemoryRecallTemporalOperation::Current,
            user_query: "history".into(),
            system_max_len: 512,
            recent_messages_limit: limit,
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
            structured_query_facets: Vec::new(),
            tool_registry_refs: Vec::new(),
        })
        .unwrap();
    projection
        .provider_payload()
        .recent_messages()
        .iter()
        .map(|m| m.content.clone())
        .collect()
}
fn transition(
    rt: &MemoryRuntime,
    kind: TranscriptLifecycleTransition,
    target: Option<String>,
) -> MemoryTranscriptLifecycleReport {
    rt.request_transcript_lifecycle(MemoryTranscriptLifecycleRequest {
        memory_space_id: rt.memory_space_id().into(),
        channel_id: "chat".into(),
        conversation_id: "long".into(),
        turn_id: target,
        transition: kind,
        reason: "owner request".into(),
    })
    .unwrap()
}

#[test]
fn interrupted_page_seal_and_checkpoint_choose_one_committed_history_without_read_only_writes() {
    for (cut, committed) in [
        (Cut::PartialPage, false),
        (Cut::TornSeal, false),
        (Cut::Sealed, true),
        (Cut::SwitchedRoot, false),
    ] {
        let flash = Arc::new(Flash::default());
        let fw = Arc::new(Firmware::default());
        let rt = runtime(flash.clone(), fw.clone());
        rt.finalize_turn(turn(&rt, "long", 1)).unwrap();
        flash.arm(cut);
        assert_eq!(
            rt.finalize_turn(turn(&rt, "long", 2))
                .err()
                .unwrap()
                .stage(),
            "test_power_cut"
        );
        assert_eq!(
            replay(&rt, "long", 10, None).slice.turns.len(),
            if committed { 2 } else { 1 }
        );
        drop(rt);
        fw.available.store(0, SeqCst);
        let writes = flash.writes.load(SeqCst);
        let rt = runtime(flash.clone(), fw.clone());
        assert_eq!(
            replay(&rt, "long", 10, None).slice.turns.len(),
            if committed { 2 } else { 1 }
        );
        assert_eq!(flash.writes.load(SeqCst), writes);
        drop(rt);
        fw.available.store(12 * 1024 * 1024, SeqCst);
        let rt = runtime(flash, fw);
        rt.finalize_turn(turn(&rt, "long", 2)).unwrap();
        let page = replay(&rt, "long", 10, None);
        assert_eq!(
            page.slice
                .turns
                .into_iter()
                .map(|t| t.sequence)
                .collect::<Vec<_>>(),
            vec![1, 2]
        );
    }
}

#[test]
fn incomplete_capacity_keeps_established_flash_readable_and_provisioning_preserves_old_files() {
    let flash = Arc::new(Flash::default());
    let fw = Arc::new(Firmware::default());
    flash.bound_unknown.store(true, SeqCst);
    assert_eq!(
        handle(flash.clone(), fw.clone()).err().unwrap().stage(),
        "store_medium_capacity"
    );
    assert_eq!(flash.writes.load(SeqCst), 0);
    flash.bound_unknown.store(false, SeqCst);
    let rt = runtime(flash.clone(), fw.clone());
    rt.finalize_turn(turn(&rt, "long", 1)).unwrap();
    drop(rt);
    for (unknown, heap, largest) in [
        (true, 224 * 1024, 128 * 1024),
        (false, 48 * 1024, 16 * 1024),
        (false, 224 * 1024, 6144),
    ] {
        flash.bound_unknown.store(unknown, SeqCst);
        fw.heap.store(heap, SeqCst);
        fw.largest.store(largest, SeqCst);
        let writes = flash.writes.load(SeqCst);
        let h = handle(flash.clone(), fw.clone()).unwrap();
        assert_eq!(h.open_report().mount_mode, StoreMountMode::ReadOnlyCapacity);
        let rt = mount(h, Arc::new(TestClock(AtomicU64::new(1_800_000_001))));
        assert_eq!(replay(&rt, "long", 1, None).slice.turns.len(), 1);
        assert_eq!(
            rt.finalize_turn(turn(&rt, "long", 2))
                .err()
                .unwrap()
                .stage(),
            "store_medium_capacity"
        );
        assert_eq!(flash.writes.load(SeqCst), writes);
    }
    fw.largest.store(2048, SeqCst);
    let writes = flash.writes.load(SeqCst);
    assert_eq!(
        handle(flash.clone(), fw.clone()).err().unwrap().stage(),
        "store_medium_capacity"
    );
    assert_eq!(flash.writes.load(SeqCst), writes);
    let old = Arc::new(Flash::default());
    old.write_file_durable("mf.j", b"original old manifest", true)
        .unwrap();
    old.write_file_durable("snap.b", b"original old snapshot", true)
        .unwrap();
    let original = old.old_files();
    let writes = old.writes.load(SeqCst);
    assert_eq!(
        handle(old.clone(), fw).err().unwrap().stage(),
        "compact_esp_page_store"
    );
    assert_eq!(old.old_files(), original);
    assert_eq!(old.writes.load(SeqCst), writes);
}

#[test]
fn corruption_in_committed_seal_or_referenced_fragment_fails_closed() {
    for seal in [true, false] {
        let flash = Arc::new(Flash::default());
        let fw = Arc::new(Firmware::default());
        let rt = runtime(flash.clone(), fw.clone());
        let mut request = turn(&rt, "long", 1);
        request.turn.input_messages[0].content = "fragment-check".repeat(250);
        request.turn.assistant_messages[0].message.content = "second-fragment".repeat(150);
        rt.finalize_turn(request).unwrap();
        drop(rt);
        if seal {
            flash.corrupt_seal();
        } else {
            flash.corrupt_content("fragment-check");
        }
        fw.available.store(0, SeqCst);
        let writes = flash.writes.load(SeqCst);
        if seal {
            assert_eq!(
                handle(flash.clone(), fw).err().unwrap().stage(),
                "compact_esp_page_store"
            );
        } else {
            let rt = runtime(flash.clone(), fw);
            let result = rt.replay_transcript(MemoryTranscriptReplayRequest {
                memory_space_id: rt.memory_space_id().to_owned(),
                channel_id: "chat".into(),
                conversation_id: "long".into(),
                limit: 1,
                cursor: None,
                view: TranscriptReplayView::HostUi,
            });
            assert_eq!(result.err().unwrap().stage(), "compact_esp_page_store");
        }
        assert_eq!(flash.writes.load(SeqCst), writes);
    }
}

#[test]
fn signed_history_snapshot_privacy_and_conversation_withdrawal_survive_reopen() {
    let flash = Arc::new(Flash::default());
    let fw = Arc::new(Firmware::default());
    let rt = runtime(flash.clone(), fw.clone());
    for seq in 1..=4 {
        rt.finalize_turn(turn(&rt, "long", seq)).unwrap();
    }
    let first = replay(&rt, "long", 2, None);
    let cursor = first.next_cursor.unwrap();
    rt.finalize_turn(turn(&rt, "long", 5)).unwrap();
    assert_eq!(
        replay(&rt, "long", 2, Some(cursor.clone()))
            .slice
            .turns
            .into_iter()
            .map(|t| t.sequence)
            .collect::<Vec<_>>(),
        vec![3, 4]
    );
    let prior = turn(&rt, "long", 4).turn.turn_id;
    transition(&rt, TranscriptLifecycleTransition::Mask, Some(prior));
    let stale = rt
        .replay_transcript(MemoryTranscriptReplayRequest {
            memory_space_id: rt.memory_space_id().to_owned(),
            channel_id: "chat".into(),
            conversation_id: "long".into(),
            limit: 2,
            cursor: Some(cursor),
            view: TranscriptReplayView::HostUi,
        })
        .err()
        .unwrap();
    assert_eq!(stale.stage(), "conversation_transcript_query_cursor_stale");
    let mut private = turn(&rt, "long", 6);
    private.turn.input_messages[0].authority = MemoryEvidenceAuthority::PrivateGardenInternal;
    private.turn.input_messages[0].content = "private-sentinel".into();
    rt.finalize_turn(private).unwrap();
    let recent = project(&rt, 3);
    assert!(!recent.iter().any(|m| m.contains("private-sentinel")));
    assert!(recent.contains(&"output 6".into()));
    let report = transition(&rt, TranscriptLifecycleTransition::DeleteRaw, None);
    assert_eq!(report.transcript.affected_turns, 6);
    assert_eq!(report.transcript.deferred_raw_reclamation_turns, Some(6));
    drop(rt);
    let rt = runtime(flash, fw);
    assert!(project(&rt, 10).is_empty());
    let page = replay(&rt, "long", 9, None);
    for t in page.slice.turns {
        assert!(t.input_messages.iter().all(|m| m.content.is_none()));
        assert!(t
            .assistant_messages
            .iter()
            .all(|m| m.message.content.is_none()));
    }
}

#[test]
fn explicit_reclamation_at_the_watermark_recovers_normal_writes_without_external_free_space() {
    let flash = Arc::new(Flash::default());
    let fw = Arc::new(Firmware::default());
    let rt = runtime(flash.clone(), fw.clone());
    for i in 1..=28 {
        let mut req = turn(&rt, "long", i);
        req.turn.input_messages[0].content = format!("reclaim-only-sentinel-{i:02}-").repeat(120);
        rt.finalize_turn(req).unwrap();
    }
    let reserve = bm_core::budget::EmbeddedWriteHeadroom::flash_reserve(16 * 1024 * 1024);
    flash.reserve_for_host(reserve);
    fw.available.store(flash.remaining(), SeqCst);
    rt.refresh_runtime_resource_snapshot().unwrap();
    assert_eq!(
        rt.finalize_turn(turn(&rt, "long", 29))
            .err()
            .unwrap()
            .stage(),
        "store_medium_capacity"
    );
    assert!(flash.contains("reclaim-only-sentinel-28-"));
    let result = transition(&rt, TranscriptLifecycleTransition::DeleteRaw, None);
    assert_eq!(result.transcript.deferred_raw_reclamation_turns, Some(28));
    drop(rt);
    let rt = runtime(flash.clone(), fw.clone());
    for _ in 0..28 {
        rt.run_retention_compaction(MemoryRetentionCompactionRequest {
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
        })
        .unwrap();
        fw.available.store(flash.remaining(), SeqCst);
        rt.refresh_runtime_resource_snapshot().unwrap();
    }
    let writes = flash.writes.load(SeqCst);
    let repeat = transition(&rt, TranscriptLifecycleTransition::DeleteRaw, None);
    assert_eq!(repeat.transcript.affected_turns, 0);
    assert_eq!(repeat.transcript.deferred_raw_reclamation_turns, Some(0));
    assert_eq!(writes, flash.writes.load(SeqCst));
    assert!(!flash.contains("reclaim-only-sentinel-"));
    assert!(flash.remaining() > reserve);
    rt.finalize_turn(turn(&rt, "long", 29)).unwrap();
    assert_eq!(replay(&rt, "long", 2, None).slice.turns[0].sequence, 29);
}
#[test]
fn independently_mounted_handles_share_committed_generation() {
    let flash = Arc::new(Flash::default());
    let fw = Arc::new(Firmware::default());
    let a = runtime(flash.clone(), fw.clone());
    let b = runtime(flash, fw);
    std::thread::scope(|scope| {
        let a = &a;
        let b = &b;
        let first = scope.spawn(move || {
            a.finalize_turn(turn(a, "long", 1))
                .unwrap()
                .transcript_commit
                .unwrap()
                .sequence
        });
        let second = scope.spawn(move || {
            b.finalize_turn(turn(b, "long", 2))
                .unwrap()
                .transcript_commit
                .unwrap()
                .sequence
        });
        let mut values = [first.join().unwrap(), second.join().unwrap()];
        values.sort_unstable();
        assert_eq!(values, [1, 2]);
    });
    for rt in [&a, &b] {
        assert_eq!(replay(rt, "long", 3, None).slice.turns.len(), 2);
    }
}

#[test]
fn private_only_append_preserves_catalog_rows_and_continuations_and_mixed_counts() {
    let flash = Arc::new(Flash::default());
    let fw = Arc::new(Firmware::default());
    let clock = Arc::new(TestClock(AtomicU64::new(1_800_000_001)));
    let rt = mount(handle(flash, fw).unwrap(), clock.clone());
    rt.finalize_turn(turn(&rt, "long", 1)).unwrap();
    clock.0.fetch_add(10, SeqCst);
    rt.finalize_turn(turn(&rt, "other", 1)).unwrap();
    let list = |cursor, limit| {
        rt.list_conversations(MemoryConversationListRequest {
            channel_id: Some("chat".into()),
            lifecycle: TranscriptCatalogLifecycle::ActiveOnly,
            limit,
            cursor,
            view: TranscriptReplayView::HostUi,
        })
        .unwrap()
        .page
    };
    let before = list(None, 9).conversations;
    assert_eq!(before[0].key.conversation_id, "other");
    let first = list(None, 1);
    clock.0.fetch_add(1000, SeqCst);
    let mut hidden = turn(&rt, "long", 2);
    hidden.turn.input_messages[0].authority = MemoryEvidenceAuthority::PrivateGardenInternal;
    hidden.turn.delivery_status = MemoryTurnDeliveryStatus::UserOnly;
    hidden.turn.assistant_messages.clear();
    rt.finalize_turn(hidden).unwrap();
    assert_eq!(list(None, 9).conversations, before);
    assert_eq!(
        list(first.next_cursor, 1).conversations,
        vec![before[1].clone()]
    );
    let replayed = replay(&rt, "long", 1, None);
    assert!(!replayed.has_more);
    assert_eq!(replayed.slice.turns.len(), 1);
    let mut mixed = turn(&rt, "long", 3);
    mixed.turn.input_messages[0].authority = MemoryEvidenceAuthority::PrivateGardenInternal;
    rt.finalize_turn(mixed).unwrap();
    let after = list(None, 9).conversations;
    assert_eq!(after[0].key.conversation_id, "long");
    assert_eq!(after[0].visible_turn_count, 2);
    assert_eq!(after[0].visible_message_count, 3);
    assert_eq!(
        after[0].last_visible_observed_at,
        Some(clock.0.load(SeqCst))
    );
}

#[test]
fn measured_native_sdk_allocations_and_io_fit_firmware_facts() {
    let flash = Arc::new(Flash::default());
    let fw = Arc::new(Firmware::default());
    fn measure<T>(op: &str, flash: &Flash, fw: &Firmware, run: impl FnOnce() -> T) -> T {
        let reads = flash.reads.load(SeqCst);
        let read_bytes = flash.reads_bytes.load(SeqCst);
        let writes = flash.writes.load(SeqCst);
        let start = std::time::Instant::now();
        let (value, peak, largest) = allocation::measure(run);
        println!(
            "{op} native_sdk_peak_bytes={peak} largest_request_bytes={largest} \
             file_reads={} read_bytes={} file_mutations={} duration_us={} \
             model_free_internal={} model_largest_internal={}",
            flash.reads.load(SeqCst) - reads,
            flash.reads_bytes.load(SeqCst) - read_bytes,
            flash.writes.load(SeqCst) - writes,
            start.elapsed().as_micros(),
            fw.heap.load(SeqCst),
            fw.largest.load(SeqCst),
        );
        assert!(peak as u64 <= fw.heap.load(SeqCst) - 8192);
        assert!(largest as u64 <= fw.largest.load(SeqCst));
        value
    }
    let rt = measure("provision", &flash, &fw, || {
        runtime(flash.clone(), fw.clone())
    });
    for seq in 1..=300 {
        rt.finalize_turn(turn(&rt, "long", seq)).unwrap();
    }
    measure("public_finalize_301", &flash, &fw, || {
        rt.finalize_turn(turn(&rt, "long", 301)).unwrap()
    });
    drop(rt);
    fw.available.store(0, SeqCst);
    let rt = measure("cold_read_only_builder", &flash, &fw, || {
        runtime(flash.clone(), fw.clone())
    });
    measure("project_last_two_messages", &flash, &fw, || project(&rt, 2));
    let page = measure("export_limit_64", &flash, &fw, || {
        rt.export_transcript(MemoryTranscriptExportRequest {
            memory_space_id: rt.memory_space_id().into(),
            channel_id: "chat".into(),
            conversation_id: "long".into(),
            limit: 64,
            cursor: None,
        })
        .unwrap()
    });
    println!("export_limit_64 returned_turns={}", page.slice.turns.len());
    assert!((1..=64).contains(&page.slice.turns.len()));
    assert!(page.has_more);
}

#[test]
fn stale_firmware_observation_is_refreshed_at_public_entry_before_page_work() {
    let flash = Arc::new(Flash::default());
    let fw = Arc::new(Firmware::default());
    fw.ttl.store(1_200, SeqCst);
    let rt = runtime(flash, fw.clone());
    rt.finalize_turn(turn(&rt, "long", 1)).unwrap();
    let probes = fw.calls.load(SeqCst);
    std::thread::sleep(std::time::Duration::from_millis(1250));
    fw.ttl.store(120_000, SeqCst);
    assert_eq!(replay(&rt, "long", 1, None).slice.turns.len(), 1);
    assert_eq!(fw.calls.load(SeqCst), probes + 1);
    rt.finalize_turn(turn(&rt, "long", 2)).unwrap();
    assert_eq!(fw.calls.load(SeqCst), probes + 1);
}

#[test]
fn esp_compact_rejects_non_empty_external_grounded_snippets_and_forwards_empty() {
    let flash = Arc::new(Flash::default());
    let fw = Arc::new(Firmware::default());
    let rt = runtime(flash, fw);
    let req = MemoryProjectionRequest {
        binding: ProceduralProjectionBindingV1::Preview,
        temporal_operation: MemoryRecallTemporalOperation::Current,
        user_query: "history".into(),
        system_max_len: 512,
        recent_messages_limit: 2,
        pressure: PressureLevel::Normal,
        mode_input: RuntimeLifecycleModeInput::default(),
        structured_query_facets: Vec::new(),
        tool_registry_refs: Vec::new(),
    };
    assert!(rt
        .project_with_options(
            req.clone(),
            bm_sdk::MemoryProjectionOptions::new().external_snippets(&[])
        )
        .is_ok());

    let snippets = [ExternalGroundedSnippetV1 {
        snippet_id: "esp-ext-1".to_string(),
        source_system: "ragflow".to_string(),
        collection_id: None,
        title: None,
        locator: None,
        content: "external snippet rejected on esp".to_string(),
        relevance_score_bps: Some(8000),
        observed_at: Some(1_800_000_000),
    }];
    let err = match rt.project_with_options(
        req,
        bm_sdk::MemoryProjectionOptions::new().external_snippets(&snippets),
    ) {
        Ok(_) => panic!("non-empty external snippets must fail on esp"),
        Err(err) => err,
    };
    assert_eq!(err.stage(), "external_grounded_snippets");
    assert_eq!(
        err.class(),
        Some(bm_core::ErrorClass::CapabilityUnavailable)
    );
    assert!(matches!(
        err,
        Error::CapabilityUnavailable {
            stage: "external_grounded_snippets",
            reason: bm_core::CapabilityUnavailableReason::ForbiddenByProfile,
            ..
        }
    ));

    let brief_req = MemoryBriefProjectionRequest {
        binding: ProceduralProjectionBindingV1::Preview,
        temporal_operation: MemoryRecallTemporalOperation::Current,
        user_query: "brief".into(),
        system_max_len: 512,
        pressure: PressureLevel::Normal,
        mode_input: RuntimeLifecycleModeInput::default(),
        structured_query_facets: Vec::new(),
        tool_registry_refs: Vec::new(),
        max_episodic_pulses: 2,
        max_factual_items: 2,
        include_procedural_hints: false,
    };
    let brief_err = match rt.project_brief_with_options(
        brief_req,
        bm_sdk::MemoryProjectionOptions::new().external_snippets(&snippets),
    ) {
        Ok(_) => panic!("non-empty brief external snippets must fail on esp"),
        Err(err) => err,
    };
    assert_eq!(brief_err.stage(), "external_grounded_snippets");
    assert_eq!(
        brief_err.class(),
        Some(bm_core::ErrorClass::CapabilityUnavailable)
    );
    assert!(matches!(
        brief_err,
        Error::CapabilityUnavailable {
            stage: "external_grounded_snippets",
            reason: bm_core::CapabilityUnavailableReason::ForbiddenByProfile,
            ..
        }
    ));
}

#[path = "esp_paged_store_contract/observability_and_gates.rs"]
mod observability_and_gates;
#[path = "esp_paged_store_contract/publication.rs"]
mod publication;
