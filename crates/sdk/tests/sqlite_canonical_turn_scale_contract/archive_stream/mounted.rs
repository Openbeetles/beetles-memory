use super::*;

#[path = "mounted/process.rs"]
mod process;

const INCOMING: &str = "quartz arrived in the governed source archive";
const LOCAL: &str = "the concurrent writer keeps this local turn";

fn import(
    runtime: &MemoryRuntime,
    archive: &Path,
) -> bm_core::Result<MemorySpaceArchiveStreamReport> {
    runtime.import_memory_space_stream(scope(runtime), PRIVATE, archive, |_| {
        ControlFlow::Continue(())
    })
}

fn generation(path: &Path) -> i64 {
    read_only(path)
        .query_row(
            "SELECT logical_revision FROM bm_archive_clock WHERE singleton = 1",
            [],
            |row| row.get(0),
        )
        .unwrap()
}

fn staged_events(path: &Path) -> i64 {
    read_only(path)
        .query_row(
            "SELECT coalesce(max(g.event_count),0) FROM bm_archive_owners h
         JOIN bm_archive_generations g ON g.id=h.pending",
            [],
            |r| r.get(0),
        )
        .unwrap()
}

fn retired_events(path: &Path) -> i64 {
    read_only(path)
        .query_row(
            "SELECT count(*) FROM bm_event_rows e
           JOIN bm_archive_retired r ON r.address=e.address AND r.generation=e.generation
           JOIN bm_archive_owners h ON h.address=r.address WHERE h.generation!=r.generation",
            [],
            |r| r.get(0),
        )
        .unwrap()
}

fn maintain(runtime: &MemoryRuntime) {
    runtime
        .maintain(
            &mut LocalModel,
            &LocalModel,
            MemoryMaintenanceRequest {
                ingress: IngressKind::User,
                user_content: String::new(),
                reply_content: String::new(),
                tool_calls: 0,
                external_content_used: false,
                pressure: PressureLevel::Normal,
                mode_input: RuntimeLifecycleModeInput::default(),
            },
        )
        .unwrap();
}

fn assert_conflict(error: bm_sdk::Error, expected: MemorySpaceImportConflict) {
    let bm_sdk::Error::Other { stage, source } = error else {
        panic!("expected a typed source conflict, got {error:?}");
    };
    assert_eq!(stage, "memory_space_import");
    assert_eq!(
        source.downcast_ref::<MemorySpaceImportConflict>(),
        Some(&expected)
    );
}

fn withdraw(runtime: &MemoryRuntime) {
    let denied = runtime
        .request_transcript_lifecycle(MemoryTranscriptLifecycleRequest {
            memory_space_id: runtime.memory_space_id().into(),
            channel_id: CHANNEL.into(),
            conversation_id: CONVERSATION.into(),
            turn_id: Some("turn-1".into()),
            transition: TranscriptLifecycleTransition::DeleteRaw,
            reason: "withdraw mounted archive source".into(),
        })
        .unwrap();
    assert_eq!(denied.transcript.affected_turns, 1);
    assert!(replay(runtime).iter().all(|text| text != RAW));
}

// Seed both databases from the same canonical turn, including its original clock and IDs.
fn existing_destination(fixture: &Fixture, source: &MemoryRuntime) -> PathBuf {
    let initial = fixture.root.join("initial.bm");
    exported(source, &initial);
    let path = fixture.root.join("mounted.sqlite3");
    restore(source, &initial, &path).unwrap();
    path
}

#[test]
fn replaces_the_mounted_subject_atomically_and_preserves_sibling_queries() {
    let fixture = Fixture::create();
    let source = open(&fixture.db(), Some(CONVERSATION));
    commit(&source, 1, RAW);
    let path = existing_destination(&fixture, &source);
    let target = open(&path, Some(CONVERSATION));
    let continuing_reader = open(&path, Some(CONVERSATION));
    let other = other_subject(&path);
    commit(&other, 1, FOREIGN);
    let sibling_before = whole(&other);
    let target_manifest = whole(&target)["snapshot"]["schema_manifest"].clone();
    assert_eq!(replay(&target), [RAW]);
    assert_eq!(replay(&other), [FOREIGN]);

    commit(&source, 2, INCOMING);
    update_source_review(&source, 1);
    let incoming = fixture.root.join("incoming.bm");
    let report = exported(&source, &incoming);
    let mut expected = whole(&source);
    // A scoped import preserves the destination database's own creation and open times.
    for field in ["created_at_unix_secs", "last_opened_at_unix_secs"] {
        expected["snapshot"]["schema_manifest"][field] = target_manifest[field].clone();
    }
    assert_eq!(import(&target, &incoming).unwrap(), report);
    assert_eq!(replay(&continuing_reader), [RAW, INCOMING]);
    assert_eq!(whole(&target)["snapshot"], expected["snapshot"]);
    assert_eq!(whole(&other), sibling_before);
    assert_eq!(replay(&other), [FOREIGN]);
    drop((target, other, continuing_reader));
    assert_eq!(replay(&open(&path, Some(CONVERSATION))), [RAW, INCOMING]);
    assert_eq!(replay(&other_subject(&path)), [FOREIGN]);
}

#[test]
fn cancellation_and_a_corrupt_event_leave_a_mounted_destination_unmodified() {
    let fixture = Fixture::create();
    let source = open(&fixture.db(), Some(CONVERSATION));
    commit(&source, 1, RAW);
    let path = existing_destination(&fixture, &source);
    let target = open(&path, Some(CONVERSATION));
    commit(&source, 2, INCOMING);
    for revision in 1..=130 {
        update_source_review(&source, revision);
    }
    let incoming = fixture.root.join("incoming.bm");
    let allowed = exported(&source, &incoming);
    let before = whole(&target);
    let revision = generation(&path);
    let mut cancelled = false;
    let failure = target
        .import_memory_space_stream(scope(&target), PRIVATE, &incoming, |events| {
            if events == 0 || events == allowed.events {
                return ControlFlow::Continue(());
            }
            assert!(events < allowed.events);
            cancelled = true;
            ControlFlow::Break(())
        })
        .unwrap_err();
    assert!(cancelled && failure.to_string().contains("cancelled"));
    assert_eq!(generation(&path), revision);
    assert_eq!(whole(&target), before);

    let corrupt = fixture.root.join("corrupt.bm");
    let mut bytes = fs::read(&incoming).unwrap();
    let (_, _, last_event) = wire_layout(&incoming);
    bytes[last_event as usize] ^= 1;
    fs::write(&corrupt, bytes).unwrap();
    let failure = import(&target, &corrupt).unwrap_err();
    assert_eq!(failure.stage(), "memory_space_archive_wire");
    assert!(failure.to_string().contains("frame_digest_mismatch"));
    assert_eq!(generation(&path), revision);
    assert_eq!(whole(&target), before);
    assert_eq!(replay(&open(&path, Some(CONVERSATION))), [RAW]);
}

#[test]
fn an_old_archive_reports_the_exact_omitted_turn_count_and_cannot_restore_deleted_raw() {
    let fixture = Fixture::create();
    let path = fixture.db();
    let target = open(&path, Some(CONVERSATION));
    commit(&target, 1, RAW);
    let prior = fixture.root.join("before.bm");
    exported(&target, &prior);
    commit(&target, 2, "first local source");
    commit(&target, 3, "second local source");
    let before = whole(&target);
    let revision = generation(&path);
    let error = import(&target, &prior).unwrap_err();
    assert_conflict(
        error,
        MemorySpaceImportConflict::TranscriptTurnsOmitted {
            scope: scope(&target),
            turn_count: 2,
        },
    );
    assert_eq!(generation(&path), revision);
    assert_eq!(whole(&target), before);
    assert_eq!(
        replay(&target),
        [RAW, "first local source", "second local source"]
    );

    let old_raw = fixture.root.join("before-withdrawal.bm");
    exported(&target, &old_raw);
    withdraw(&target);
    let after_withdrawal = whole(&target);
    let revision = generation(&path);
    let error = import(&target, &old_raw).unwrap_err();
    assert_conflict(error, MemorySpaceImportConflict::ExistingTranscriptDiffers);
    assert_eq!(generation(&path), revision);
    assert_eq!(whole(&target), after_withdrawal);
    assert_eq!(
        replay(&open(&path, Some(CONVERSATION))),
        ["first local source", "second local source"]
    );
}

#[derive(Clone, Copy)]
enum ConcurrentWrite {
    Append,
    DeleteRaw,
    AppendSibling,
    ReviseSharedFact,
}

fn write_shared_fact(runtime: &MemoryRuntime, revision: u32) -> String {
    let draft = LongTermMemoryDraft {
        kind: LongTermMemoryKind::Fact,
        topic: "mounted_archive_shared_observation".into(),
        content: format!("The shared observation is at revision {revision}."),
        keywords: vec!["observation".into()],
        privacy: MemoryPrivacyClass::SharedWithSubject,
        source_chat_id: None,
        source_type: None,
        source_scope: None,
        subject_visibility: MemorySubjectVisibilityPolicy::AllSubjects,
        provenance: LongTermMemoryProvenance::new(MemoryEvidenceAuthority::UserAsserted),
        confidence: None,
        freshness: None,
        stale_hint: None,
        supporting_citations: Vec::new(),
        canonical_entities: Vec::new(),
        evidence_count: None,
        observed_at: Some(1_800_000_000 + u64::from(revision)),
        source_revision: Some(u64::from(revision)),
        governed_evidence_refs: Vec::new(),
    };
    let id = draft.stable_id().unwrap();
    let report = runtime
        .write(MemoryWriteRequest::LongTermExtraction {
            extraction: ParsedLongTermMemoryExtraction {
                upserts: vec![draft],
                deletes: Vec::new(),
                skill_writes: Vec::new(),
            },
        })
        .unwrap();
    assert!(report.accepted);
    id
}

#[test]
fn another_connection_can_commit_during_input_and_prevents_publication() {
    let fixture = Fixture::create();
    let source = open(&fixture.db(), Some(CONVERSATION));
    commit(&source, 1, RAW);
    let initial = fixture.root.join("initial.bm");
    exported(&source, &initial);
    commit(&source, 2, INCOMING);
    for revision in 1..=130 {
        update_source_review(&source, revision);
    }
    let incoming = fixture.root.join("incoming.bm");
    let report = exported(&source, &incoming);
    for (index, change) in [
        ConcurrentWrite::Append,
        ConcurrentWrite::DeleteRaw,
        ConcurrentWrite::AppendSibling,
        ConcurrentWrite::ReviseSharedFact,
    ]
    .into_iter()
    .enumerate()
    {
        let path = fixture.root.join(format!("mounted-{index}.sqlite3"));
        restore(&source, &initial, &path).unwrap();
        let target = open(&path, Some(CONVERSATION));
        let writer = match change {
            ConcurrentWrite::AppendSibling | ConcurrentWrite::ReviseSharedFact => {
                other_subject(&path)
            }
            _ => open(&path, Some(CONVERSATION)),
        };
        let fact = matches!(change, ConcurrentWrite::ReviseSharedFact)
            .then(|| write_shared_fact(&writer, 1));
        let mut after_write = None;
        let failure = target
            .import_memory_space_stream(scope(&target), PRIVATE, &incoming, |events| {
                let ready = match change {
                    ConcurrentWrite::ReviseSharedFact => {
                        events == report.events && staged_events(&path) > 0
                    }
                    _ => events > 0 && events < report.events,
                };
                if ready && after_write.is_none() {
                    std::thread::scope(|threads| {
                        let write = threads.spawn(|| match change {
                            ConcurrentWrite::Append => commit(&writer, 3, LOCAL),
                            ConcurrentWrite::DeleteRaw => withdraw(&writer),
                            ConcurrentWrite::AppendSibling => commit(&writer, 1, FOREIGN),
                            ConcurrentWrite::ReviseSharedFact => {
                                assert_eq!(Some(write_shared_fact(&writer, 2)), fact);
                            }
                        });
                        std::thread::sleep(Duration::from_millis(30));
                        write.join().unwrap();
                    });
                    after_write = Some(generation(&path));
                }
                ControlFlow::Continue(())
            })
            .unwrap_err();
        assert_eq!(
            generation(&path),
            after_write.expect("the write must commit while unread frames remain"),
            "the failed import committed a transaction"
        );
        assert!(
            matches!(
                failure,
                bm_sdk::Error::Conflict {
                    stage: "memory_space_archive_stream",
                    ..
                }
            ),
            "{failure:?}"
        );
        let actual = replay(&open(&path, Some(CONVERSATION)));
        match change {
            ConcurrentWrite::Append => assert_eq!(actual, [RAW, LOCAL]),
            ConcurrentWrite::DeleteRaw => assert!(actual.is_empty()),
            ConcurrentWrite::AppendSibling => {
                assert_eq!(replay(&other_subject(&path)), [FOREIGN]);
                assert_eq!(actual, [RAW]);
            }
            ConcurrentWrite::ReviseSharedFact => {
                let detail = target
                    .get_long_term_memory(MemoryLongTermDetailRequest {
                        target: MemoryLongTermTarget::RecordId(fact.unwrap()),
                        view: MemoryLongTermControlView::Operator,
                    })
                    .unwrap();
                assert_eq!(
                    detail.record.unwrap().content,
                    "The shared observation is at revision 2."
                );
                assert_eq!(actual, [RAW]);
            }
        }
    }
}

#[test]
fn a_valid_event_stream_above_one_transaction_publishes_to_existing_readers() {
    let fixture = Fixture::create();
    let source = open(&fixture.db(), Some(CONVERSATION));
    commit(&source, 1, RAW);
    let path = existing_destination(&fixture, &source);
    let target = open(&path, Some(CONVERSATION));
    let reader = open(&path, Some(CONVERSATION));
    let budget = target.runtime_budget().store_budget;
    let allowed = budget.event_log_max_items;
    update_source_review(&source, 1);
    let initial = event_ids(&whole(&source)).len();
    update_source_review(&source, 2);
    let after_update = event_ids(&whole(&source)).len();
    let events_per_update = after_update - initial;
    assert!(events_per_update > 0 && after_update <= allowed);
    let additional = (allowed + 1 - after_update).div_ceil(events_per_update);
    for revision in 3..=2 + additional as u64 {
        if revision % 1024 == 0 {
            source.refresh_runtime_resource_snapshot().unwrap();
        }
        update_source_review(&source, revision);
    }
    let archive = fixture.root.join("above-limit.bm");
    let sent = exported(&source, &archive);
    assert!(sent.events > allowed as u64 && sent.events <= (allowed + events_per_update) as u64);
    assert!(sent.payload_bytes <= budget.import_max_bytes as u64);
    eprintln!(
        "mounted import limit={allowed} events, archive={} events and {} payload bytes",
        sent.events, sent.payload_bytes
    );
    let revision = generation(&path);
    let mut between_batches = false;
    let result = target.import_memory_space_stream(scope(&target), PRIVATE, &archive, |events| {
        if events > 0 && events < sent.events && !between_batches {
            between_batches = true;
            assert_eq!(generation(&path), revision);
            let observer = read_only(&path);
            let prior: i64 = observer.query_row("SELECT max(sequence) FROM bm_event_log", [], |r| r.get(0)).unwrap();
            assert_eq!(replay(&reader), [RAW]);
            let mut event_types = observer.prepare("SELECT json_extract(event_json,'$.plane'), json_extract(event_json,'$.payload.operation'), json_extract(event_json,'$.reason') FROM bm_event_log WHERE sequence>?1 ORDER BY sequence").unwrap();
            let observations = event_types.query_map([prior], |r| Ok((r.get::<_, Option<String>>(0)?,r.get::<_,Option<String>>(1)?,r.get::<_,Option<String>>(2)?))).unwrap().collect::<rusqlite::Result<Vec<_>>>().unwrap();
            eprintln!("mounted concurrent HostUi read: revision={revision}->{} events={observations:?}", generation(&path));
        }
        ControlFlow::Continue(())
    }).unwrap();
    assert!(between_batches);
    assert_eq!(result, sent);
    assert!(generation(&path) > revision);
    assert_eq!(replay(&reader), [RAW]);
    let restored = fixture.root.join("restored.bm");
    assert_eq!(exported(&reader, &restored).events, sent.events);

    // Replacing the published archive once more retires a complete real
    // 8,195-event generation. Each ordinary maintenance call gets one batch.
    assert_eq!(import(&target, &archive).unwrap(), sent);
    let mut previous = retired_events(&path);
    assert!(previous >= sent.events as i64);
    let mut steps = 0;
    for _ in 0..8 {
        maintain(&target);
        let next = retired_events(&path);
        assert!((0..=128).contains(&(previous - next)));
        if previous > next {
            steps += 1;
        }
        previous = next;
        if steps == 2 {
            break;
        }
    }
    assert_eq!(steps, 2);
    assert_eq!(replay(&reader), [RAW]);
}
