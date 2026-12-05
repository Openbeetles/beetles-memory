use super::*;
use std::ops::ControlFlow;

fn verify<T>(label: &str, operation: impl FnOnce() -> T) -> T {
    let (result, counts) = trace::observe(operation);
    assert!(
        counts.kv_statements > 0,
        "{label} issued no observed KV statements"
    );
    assert_eq!(
        (counts.retired_page_reads, counts.retired_page_writes),
        (0, 0),
        "{label}: {counts:?}"
    );
    result
}

#[test]
fn public_operations_do_not_address_retired_json_indexes() {
    const NAME: &str =
        "query_cost::retired_pages::public_operations_do_not_address_retired_json_indexes";
    const CHILD: &str = "BM_TEST_RETIRED_PAGES_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let status = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", NAME, "--nocapture"])
            .env(CHILD, "1")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }

    trace::install();
    let fixture = Fixture::create();
    let path = fixture.db();
    let runtime = open(&path, Some("room"));
    let db = Connection::open(&path).unwrap();
    for namespace in trace::RETIRED_NAMESPACES {
        let (rows, counts) = trace::observe(|| {
            let rows: i64 = db
                .query_row(
                    "SELECT COUNT(*) FROM bm_kv_rows WHERE namespace=?1",
                    [namespace],
                    |r| r.get(0),
                )
                .unwrap();
            db.execute("DELETE FROM bm_kv_rows WHERE namespace=?1", [namespace])
                .unwrap();
            rows
        });
        assert_eq!(rows, 0);
        assert_eq!(
            (counts.retired_page_reads, counts.retired_page_writes),
            (1, 1)
        );
    }
    drop(db);
    verify("finalize_turn", || {
        finalize(&runtime, turn(&runtime, "room", 1))
    });
    verify("finalize_turn_batch", || {
        runtime
            .finalize_turn_batch(MemoryTurnBatchFinalizeRequest {
                items: vec![MemoryTurnBatchFinalizeItem {
                    turn: turn(&runtime, "room", 2),
                    learning: PostTurnLearningInputV3::empty(),
                }],
                pressure: PressureLevel::Normal,
                mode_input: Default::default(),
            })
            .unwrap()
    });
    verify("commit_transcript", || {
        runtime
            .commit_transcript(MemoryTranscriptCommitRequest {
                turn: turn(&runtime, "room", 3),
                host_refs: vec![],
            })
            .unwrap()
    });
    let search = verify("search_transcripts", || {
        runtime
            .search_transcripts(MemoryTranscriptSearchRequest {
                range: None,
                scope: MemoryTranscriptSearchScope::ExactConversation {
                    channel_id: CHANNEL.into(),
                    conversation_id: "room".into(),
                },
                query_text: "reply room turn 3".into(),
                sort: TranscriptSearchSort::RelevanceThenObservedAt,
                lifecycle: TranscriptSearchLifecycle::ActiveOnly,
                limit: 8,
                cursor: None,
                view: TranscriptReplayView::HostUi,
            })
            .unwrap()
    });
    assert!(search
        .page
        .hits
        .iter()
        .any(|hit| hit.locator.turn_id == "turn-3"));
    let catalog = verify("list_conversations", || {
        runtime
            .list_conversations(MemoryConversationListRequest {
                channel_id: Some(CHANNEL.into()),
                lifecycle: TranscriptCatalogLifecycle::ActiveOnly,
                limit: 8,
                cursor: None,
                view: TranscriptReplayView::HostUi,
            })
            .unwrap()
    });
    assert_eq!(catalog.page.conversations.len(), 1);
    let timeline = verify("query_transcript_timeline", || {
        runtime
            .query_transcript_timeline(MemoryTranscriptTimelineRequest {
                channel_id: CHANNEL.into(),
                conversation_id: "room".into(),
                anchor: TranscriptTimelineAnchor::Latest,
                limit: 8,
                cursor: None,
                view: TranscriptReplayView::HostUi,
            })
            .unwrap()
    });
    assert_eq!(timeline.page.turns.len(), 3);
    let at = search.page.hits[0].locator.observed_at;
    let activity = verify("query_transcript_activity", || {
        runtime
            .query_transcript_activity(MemoryTranscriptActivityRequest {
                channel_id: CHANNEL.into(),
                conversation_id: "room".into(),
                ranges: vec![TranscriptUtcRange {
                    start_inclusive: at,
                    end_exclusive: at + 1,
                }],
                lifecycle: TranscriptSearchLifecycle::ActiveOnly,
                view: TranscriptReplayView::HostUi,
            })
            .unwrap()
    });
    assert!(activity.activity.buckets[0].visible_message_count > 0);
    verify("mask", || {
        runtime
            .request_transcript_lifecycle(MemoryTranscriptLifecycleRequest {
                memory_space_id: runtime.memory_space_id().into(),
                channel_id: CHANNEL.into(),
                conversation_id: "room".into(),
                turn_id: Some("turn-1".into()),
                transition: TranscriptLifecycleTransition::Mask,
                reason: "private message".into(),
            })
            .unwrap()
    });
    drop(runtime);
    let runtime = verify("reopen", || open(&path, Some("room")));
    let scope =
        MemoryArchiveScope::subject(runtime.memory_space_id(), runtime.subject_id()).unwrap();
    let policy = MemorySpacePrivateMaterialPolicy::IncludePrivate;
    let archive = fixture.root.join("history.bm");
    let target = fixture.root.join("restored.sqlite");
    let report = verify("export", || {
        runtime
            .export_memory_space_stream(
                MemorySpaceExportRequest {
                    scope: scope.clone(),
                    private_material_policy: policy,
                },
                &archive,
                |_| ControlFlow::Continue(()),
            )
            .unwrap()
    });
    let restored = verify("restore", || {
        runtime
            .restore_memory_space_stream_to_new_sqlite(scope, policy, &archive, &target, |_| {
                ControlFlow::Continue(())
            })
            .unwrap()
    });
    assert_eq!(restored, report);
    for database in [path, target] {
        let db = Connection::open_with_flags(database, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        for namespace in trace::RETIRED_NAMESPACES {
            let rows: i64 = db
                .query_row(
                    "SELECT COUNT(*) FROM bm_kv_rows WHERE namespace=?1",
                    [namespace],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(rows, 0, "retired pages persisted in {namespace}");
        }
    }
}
