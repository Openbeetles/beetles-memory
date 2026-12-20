use super::*;
use std::collections::BTreeMap;

fn handle(path: &Path) -> MemoryStoreHandle {
    MemoryStoreHandle::open(StoreBackendConfig::sqlite(path, PROFILE).unwrap()).unwrap()
}

type Worker = (Arc<MemoryRuntime>, MemoryLearningEngine);

fn worker(store: &MemoryStoreHandle, chat: &str) -> Worker {
    let runtime = Arc::new(mount(store.clone(), chat, None));
    install_workload_binding(&runtime);
    let engine = MemoryLearningEngine::attach(Arc::clone(&runtime)).unwrap();
    (runtime, engine)
}

fn workload_chat(conversation: usize) -> String {
    // Independent ingress aliases plus a group continually switching conversations within a chat.
    if conversation % 4 == 0 {
        CHAT.into()
    } else {
        format!("chat-{conversation}")
    }
}

fn check_recent(runtime: &MemoryRuntime, conversation: &str, ordinal: usize) {
    let output = project(runtime, 2);
    let messages: Vec<_> = output
        .provider_payload()
        .recent_messages()
        .iter()
        .map(|m| m.content.as_str())
        .collect();
    assert_eq!(
        messages,
        [
            format!("input {conversation} turn {ordinal}"),
            format!("reply {conversation} turn {ordinal}")
        ]
    );
}

#[test]
fn production_seeded_small_subject_archive_round_trips_after_governed_writes() {
    let conversations = 3;
    let turns = 8;
    let fixture = Fixture::create();
    let path = fixture.db();
    let initial = open(&path, None);
    install_workload_binding(&initial);
    drop(initial);
    let first = handle(&path);
    let second = handle(&path);
    let mut workers: [BTreeMap<String, Worker>; 2] = Default::default();
    let mut counts = vec![0u64; conversations];
    let barrier = std::sync::Barrier::new(2);
    let first_workers = [
        worker(&first, &workload_chat(0)),
        worker(&second, &workload_chat(1)),
    ];
    let reports = std::thread::scope(|scope| {
        let handles: Vec<_> = first_workers.iter().enumerate().map(|(i, (runtime, _))| {
            let barrier = &barrier;
            scope.spawn(move || {
                let request = finalize_request(turn(runtime, &format!("conversation-{i}"), i));
                barrier.wait();
                for attempt in 1..=4 {
                    match runtime.finalize_turn(request.clone()) {
                        Ok(report) => return report,
                        Err(Error::Conflict { .. }) if attempt < 4 => {
                            eprintln!("retrying concurrent finalize {i} after CAS conflict, attempt={attempt}");
                        }
                        Err(error) => panic!("concurrent finalize {i} attempt {attempt}: {error}"),
                    }
                }
                unreachable!("last attempt always returns or fails");
            })
        }).collect();
        handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect::<Vec<_>>()
    });
    for (i, (worker, result)) in first_workers.into_iter().zip(reports).enumerate() {
        complete(
            &worker.1,
            result.memory_consolidation.job_id.as_deref().unwrap(),
        );
        assert_eq!(result.transcript_commit.unwrap().sequence, 1);
        counts[i] = 1;
        workers[i].insert(workload_chat(i), worker);
    }
    let mut last = (1usize, 1usize);
    let mut rotation = 0;
    for ordinal in 2..turns {
        let conversation = if ordinal < conversations {
            ordinal
        } else if (ordinal - conversations) % 5 < 2 {
            0
        } else {
            let chosen = rotation % conversations;
            rotation += 1;
            chosen
        };
        let channel = ordinal % 2;
        let chat = workload_chat(conversation);
        let (runtime, engine) = workers[channel]
            .entry(chat.clone())
            .or_insert_with(|| worker(if channel == 0 { &first } else { &second }, &chat));
        let name = format!("conversation-{conversation}");
        let result = finalize(runtime, turn(runtime, &name, ordinal));
        complete(
            engine,
            result.memory_consolidation.job_id.as_deref().unwrap(),
        );
        counts[conversation] += 1;
        assert_eq!(
            result.transcript_commit.unwrap().sequence,
            counts[conversation]
        );
        last = (conversation, ordinal);
    }
    drop(workers);
    drop((first, second));
    let store = handle(&path);
    let opened = store.open_report().sqlite.unwrap();
    assert!(!opened.created && opened.database_pages_read > 0);
    let conv = format!("conversation-{}", last.0);
    let chat = workload_chat(last.0);
    let reopened = mount(store, &chat, Some(&conv));
    check_recent(&reopened, &conv, last.1);
    let search = reopened
        .search_transcripts(MemoryTranscriptSearchRequest {
            range: None,
            scope: MemoryTranscriptSearchScope::ExactConversation {
                channel_id: CHANNEL.into(),
                conversation_id: conv.clone(),
            },
            query_text: format!("reply {conv} turn {}", last.1),
            sort: TranscriptSearchSort::RelevanceThenObservedAt,
            lifecycle: TranscriptSearchLifecycle::ActiveOnly,
            limit: 8,
            cursor: None,
            view: TranscriptReplayView::HostUi,
        })
        .unwrap();
    assert!(search
        .page
        .hits
        .iter()
        .any(|hit| hit.locator.turn_id == format!("turn-{}", last.1)));
    assert_eq!(shadow_rows(&path), 0);
    let archive_scope =
        MemoryArchiveScope::subject(reopened.memory_space_id(), reopened.subject_id()).unwrap();
    let policy = MemorySpacePrivateMaterialPolicy::IncludePrivate;
    let archive = reopened
        .export_memory_space(MemorySpaceExportRequest {
            scope: archive_scope.clone(),
            private_material_policy: policy,
        })
        .unwrap()
        .archive;
    let restored = mount(
        handle(&fixture.root.join("restored.sqlite3")),
        &chat,
        Some(&conv),
    );
    restored
        .import_memory_space(MemorySpaceImportRequest {
            scope: archive_scope,
            expected_private_material_policy: policy,
            archive,
        })
        .unwrap();
    check_recent(&restored, &conv, last.1);
    drop(restored);
    drop(reopened);
    verify_every_private_turn(
        &path,
        &fixture.root.join("restored.sqlite3"),
        counts.iter().sum::<u64>() as i64,
    );
    // Retain only the closed synthetic source for the independent offline
    // verifier. Never overwrite an existing database or reuse a live handle.
    if let Some(output) = std::env::var_os("BM_TEST_RETAIN_GOVERNED_FIXTURE") {
        let mut source = std::fs::File::open(&path).unwrap();
        let mut copy = std::fs::File::create_new(output).unwrap();
        let copied = std::io::copy(&mut source, &mut copy).unwrap();
        assert_eq!(copied, source.metadata().unwrap().len());
        copy.sync_all().unwrap();
    }
}

#[test]
#[ignore = "requires a sealed synthetic workload in BM_TEST_INDEX_SEALED_SQLITE"]
fn production_stream_exports_the_entire_sealed_subject_with_private_material() {
    sealed_subject_stream(MemorySpacePrivateMaterialPolicy::IncludePrivate);
}

#[test]
#[ignore = "requires a sealed synthetic workload in BM_TEST_INDEX_SEALED_SQLITE"]
fn production_stream_exports_the_entire_sealed_subject_without_private_material() {
    sealed_subject_stream(MemorySpacePrivateMaterialPolicy::ExcludePrivate);
}

fn sealed_subject_stream(policy: MemorySpacePrivateMaterialPolicy) {
    use std::{fs, ops::ControlFlow};

    let original = std::env::var_os("BM_TEST_INDEX_SEALED_SQLITE").expect("sealed SDK workload");
    let fixture = Fixture::create();
    let source = fixture.db();
    fs::copy(original, &source).unwrap();
    let inventory = |path: &Path| {
        let observer = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        ["conversation_catalog_heads", "conversation_transcript_turn"].map(|namespace| {
            observer
                .query_row(
                    "SELECT count(*) FROM bm_kv WHERE namespace=?1",
                    [namespace],
                    |row| row.get::<_, i64>(0),
                )
                .unwrap()
        })
    };
    let counts = inventory(&source);
    let public = open(&source, Some("conversation-0"));
    let scope = MemoryArchiveScope::subject(public.memory_space_id(), public.subject_id()).unwrap();
    let expected_small =
        if policy == MemorySpacePrivateMaterialPolicy::ExcludePrivate && counts[1] <= 32 {
            let whole = public
                .export_memory_space(MemorySpaceExportRequest {
                    scope: scope.clone(),
                    private_material_policy: policy,
                })
                .unwrap()
                .archive;
            let bytes = whole.to_verified_bytes().unwrap();
            let envelope: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            let events = envelope["snapshot"]["events"].as_array().unwrap();
            let mut families = BTreeMap::new();
            for event in events {
                let key = (
                    event["plane"].as_str().unwrap_or_default(),
                    event["payload"]["operation"].as_str().unwrap_or_default(),
                );
                *families.entry(key).or_insert(0) += 1;
            }
            eprintln!("whole_public_event_families={families:?}");
            Some(events.len() as u64)
        } else {
            None
        };
    let output = fixture.root.join("output");
    fs::create_dir(&output).unwrap();
    let destination = output.join("subject.bm");
    let budget = public.runtime_budget().store_budget;
    eprintln!("sealed_stream policy={policy:?} conversations={} turns={} source_bytes={} kv_max_entries={} snapshot_max_bytes={} export_max_bytes={} event_log_max_items={}", counts[0], counts[1], fs::metadata(&source).unwrap().len(), budget.kv_max_entries, budget.snapshot_max_bytes, budget.export_max_bytes, budget.event_log_max_items);
    let mut progress = None;
    let source_sequence = Connection::open_with_flags(&source, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .unwrap()
        .query_row("SELECT max(sequence) FROM bm_event_log", [], |row| {
            row.get::<_, i64>(0)
        })
        .unwrap();
    let start = Instant::now();
    let result = public.export_memory_space_stream(
        MemorySpaceExportRequest {
            scope: scope.clone(),
            private_material_policy: policy,
        },
        &destination,
        |events| {
            progress = Some(events);
            ControlFlow::Continue(())
        },
    );
    let export_time = start.elapsed();
    let report = result.expect("export the complete governed scope");
    assert_eq!(progress, Some(report.events));
    if let Some(expected) = expected_small {
        assert_eq!(report.events, expected);
    }
    let file_bytes = fs::metadata(&destination).unwrap().len();
    assert_eq!(progress, Some(report.events));
    assert!(file_bytes > report.payload_bytes && report.frames > 0 && report.events > 0);
    let restored = output.join("restore.sqlite3");
    let restore_start = Instant::now();
    let received = public
        .restore_memory_space_stream_to_new_sqlite(scope, policy, &destination, &restored, |_| {
            ControlFlow::Continue(())
        })
        .unwrap();
    let restore_time = restore_start.elapsed();
    assert_eq!(report, received);
    let restored_counts = inventory(&restored);
    if policy == MemorySpacePrivateMaterialPolicy::ExcludePrivate {
        let (events, event_bytes) =
            compare_public_workload_events(&source, &restored, &public, source_sequence);
        assert_eq!(events, report.events);
        eprintln!("sealed_stream_public_source_match events={events} event_bytes={event_bytes}");
    }
    let recovered = open(&restored, Some("conversation-0"));
    let original = project(&public, 2);
    let restored_projection = project(&recovered, 2);
    let original = original.provider_payload().recent_messages();
    assert_eq!(original.len(), 2);
    assert!(original[0]
        .content
        .starts_with("input conversation-0 turn "));
    assert!(original[1]
        .content
        .starts_with("reply conversation-0 turn "));
    let messages = restored_projection.provider_payload().recent_messages();
    if policy == MemorySpacePrivateMaterialPolicy::IncludePrivate {
        assert_eq!(restored_counts, counts);
        verify_every_private_turn(&source, &restored, counts[1]);
        assert_eq!(original, messages);
    } else {
        assert_eq!(restored_counts, [0, 0]);
        assert!(messages.is_empty());
        let page = recovered
            .list_conversations(MemoryConversationListRequest {
                channel_id: Some(CHANNEL.into()),
                lifecycle: TranscriptCatalogLifecycle::ActiveAndArchived,
                limit: 8,
                cursor: None,
                view: TranscriptReplayView::HostUi,
            })
            .unwrap()
            .page;
        assert!(page.conversations.is_empty() && page.next_cursor.is_none() && !page.has_more);
    }
    eprintln!("sealed_stream_exported policy={policy:?} published=true file_bytes={file_bytes} report={report:?} export={export_time:?} restore={restore_time:?} restored_conversations={} restored_turns={}",restored_counts[0],restored_counts[1]);
}

fn verify_every_private_turn(source: &Path, restored: &Path, expected: i64) {
    let read = |path| Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let source = read(source);
    let restored = read(restored);
    // The source may hold local worker evidence. Compare the authorized Store v33
    // projection of each canonical turn header and every transcript item row.
    let turn_sql =
        "SELECT key,value_json FROM bm_kv WHERE namespace='conversation_transcript_turn' ORDER BY key";
    let mut originals = source.prepare(turn_sql).unwrap();
    let mut copies = restored.prepare(turn_sql).unwrap();
    let mut originals = originals.query([]).unwrap();
    let mut copies = copies.query([]).unwrap();
    let mut compared = 0;
    while let Some(original) = originals.next().unwrap() {
        let copy = copies.next().unwrap().expect("restored turn header");
        assert_eq!(original.get_ref(0).unwrap(), copy.get_ref(0).unwrap());
        let parse = |r: &rusqlite::Row<'_>| {
            serde_json::from_str::<bm_core::memory::TranscriptTurnHeader>(
                r.get_ref(1).unwrap().as_str().unwrap(),
            )
            .unwrap()
        };
        let mut authorized = parse(original);
        authorized.learning_evidence = None;
        authorized.selection_receipt_id = None;
        if let Some(summary) = &mut authorized.settled_summary {
            summary.tool_observations.clear();
            if summary.delivery_status == bm_core::memory::MemoryTurnDeliveryStatus::Delivered
                && summary.message_refs.iter().all(|m| m.settlement.is_none())
            {
                summary.delivery_status = bm_core::memory::MemoryTurnDeliveryStatus::UserOnly;
            }
        }
        assert_eq!(parse(copy), authorized);
        compared += 1;
    }
    assert!(copies.next().unwrap().is_none());
    assert_eq!(compared, expected);

    let item_sql =
        "SELECT key,value_json FROM bm_kv WHERE namespace='conversation_transcript_item' ORDER BY key";
    let mut orig_items = source.prepare(item_sql).unwrap();
    let mut copy_items = restored.prepare(item_sql).unwrap();
    let mut orig_items = orig_items.query([]).unwrap();
    let mut copy_items = copy_items.query([]).unwrap();
    while let Some(original) = orig_items.next().unwrap() {
        let copy = copy_items.next().unwrap().expect("restored turn item");
        assert_eq!(original.get_ref(0).unwrap(), copy.get_ref(0).unwrap());
        let parse_val = |r: &rusqlite::Row<'_>| {
            serde_json::from_str::<serde_json::Value>(r.get_ref(1).unwrap().as_str().unwrap())
                .unwrap()
        };
        assert_eq!(parse_val(copy), parse_val(original));
    }
    assert!(copy_items.next().unwrap().is_none());
}

fn compare_public_workload_events(
    source: &Path,
    restored: &Path,
    runtime: &MemoryRuntime,
    source_sequence: i64,
) -> (u64, u64) {
    // These are the event families disclosed by the public whole archive for the
    // canonical workload. Compare every original ID and its JSON in source order.
    let source = Connection::open_with_flags(source, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let target = Connection::open_with_flags(restored, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let mut originals = source.prepare("SELECT event_id, event_json FROM bm_scoped_events
        WHERE space=?1 AND owner_kind='subject' AND owner=?2 AND subject=?2 AND sequence<=?3
        AND json_extract(event_json,'$.plane') IN ('archive_recall_addresses','conversation_recall_manifests',
          'conversation_transcript_pages','long_term_extraction_state','post_turn_governance',
          'recall_owner_scope_bindings','subject_working_continuity') ORDER BY sequence").unwrap();
    let mut copies = target
        .prepare(
            "SELECT event_id, event_json FROM bm_scoped_events
        WHERE space=?1 AND owner_kind='subject' AND owner=?2 AND subject=?2 ORDER BY sequence",
        )
        .unwrap();
    let mut original = originals
        .query(rusqlite::params![
            runtime.memory_space_id(),
            runtime.subject_id(),
            source_sequence
        ])
        .unwrap();
    let mut copy = copies
        .query([runtime.memory_space_id(), runtime.subject_id()])
        .unwrap();
    let mut events = 0;
    let mut bytes = 0;
    while let Some(source_row) = original.next().unwrap() {
        let id = source_row.get_ref(0).unwrap().as_str().unwrap();
        let expected = source_row.get_ref(1).unwrap().as_str().unwrap();
        let target_row = copy
            .next()
            .unwrap()
            .unwrap_or_else(|| panic!("missing public event {id}"));
        assert_eq!(id, target_row.get_ref(0).unwrap().as_str().unwrap());
        let actual = target_row.get_ref(1).unwrap().as_str().unwrap();
        assert_eq!(expected, actual, "public event {id}");
        assert!(
            !actual.contains("input conversation-") && !actual.contains("reply conversation-"),
            "public event includes transcript text: {id}"
        );
        events += 1;
        bytes += actual.len() as u64;
    }
    assert!(copy.next().unwrap().is_none(), "unexpected public event");
    let contains_transcript:bool=target.query_row("SELECT EXISTS(SELECT 1 FROM bm_kv WHERE instr(value_json,'input conversation-')>0 OR instr(value_json,'reply conversation-')>0)",[],|row|row.get(0)).unwrap();
    assert!(!contains_transcript);
    (events, bytes)
}
