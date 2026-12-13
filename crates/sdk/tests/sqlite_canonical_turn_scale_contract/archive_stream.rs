use super::*;
use serde_json::Value;
use std::collections::BTreeSet;
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::ops::ControlFlow;
use std::time::Duration;

const CONVERSATION: &str = "streamed-archive";
const RAW: &str = "cobalt retains this approved conversation source";
const FOREIGN: &str = "indigo belongs only to another mounted subject";
const PRIVATE: MemorySpacePrivateMaterialPolicy = MemorySpacePrivateMaterialPolicy::IncludePrivate;
const MIB: u64 = 1024 * 1024;

fn scope(runtime: &MemoryRuntime) -> MemoryArchiveScope {
    MemoryArchiveScope::subject(runtime.memory_space_id(), runtime.subject_id()).unwrap()
}

fn other_subject(path: &Path) -> MemoryRuntime {
    let store =
        MemoryStoreHandle::open(StoreBackendConfig::sqlite(path, PROFILE).unwrap()).unwrap();
    MemoryRuntime::builder()
        .identity(MemoryIdentity::new("scale-agent", "scale-owner").unwrap())
        .subject_id("another-archive-subject")
        .scope(
            MemoryScope::new(CHANNEL, CHAT)
                .unwrap()
                .with_conversation_id(CONVERSATION)
                .unwrap(),
        )
        .store(store)
        .build()
        .unwrap()
}

fn request(runtime: &MemoryRuntime) -> MemorySpaceExportRequest {
    MemorySpaceExportRequest {
        scope: scope(runtime),
        private_material_policy: PRIVATE,
    }
}

fn commit(runtime: &MemoryRuntime, ordinal: usize, content: &str) {
    let mut delta = turn(runtime, CONVERSATION, ordinal);
    delta.input_messages[0].content = content.into();
    let report = runtime
        .commit_transcript(MemoryTranscriptCommitRequest {
            turn: delta,
            host_refs: Vec::new(),
        })
        .unwrap();
    assert!(report.transcript_commit.unwrap().committed);
}

fn update_source_review(runtime: &MemoryRuntime, revision: u64) {
    let now = 1_800_000_000 + revision;
    let request = MemoryTranscriptAttrWriteRequest {
        memory_space_id: runtime.memory_space_id().into(),
        channel_id: CHANNEL.into(),
        conversation_id: CONVERSATION.into(),
        attrs: vec![TranscriptAttrEnvelope {
            attr_id: "source-review".into(),
            target: TranscriptAttrTarget {
                key: ConversationKey::new(runtime.memory_space_id(), CHANNEL, CONVERSATION)
                    .unwrap(),
                scope: TranscriptAttrScope::Turn,
                turn_id: "turn-1".into(),
                message_id: None,
            },
            key: "host.archive.review".into(),
            value_kind: TranscriptAttrValueKind::Number,
            schema_ref: None,
            value: Value::from(revision),
            visibility: HostRefVisibility::Export,
            source: TranscriptAttrSource {
                writer: "records-review".into(),
                source_kind: TranscriptAttrSourceKind::HostReported,
                written_at: now,
                audit_reason: "reviewed source".into(),
            },
            governance: TranscriptAttrGovernance {
                max_value_bytes: 128,
                redaction_policy: TranscriptAttrRedactionPolicy::FollowTranscript,
                export_allowed: true,
            },
            links: Vec::new(),
            created_at: 1_800_000_000,
            updated_at: now,
        }],
        dry_run: false,
        idempotency_key: None,
    };
    let report = runtime.record_transcript_attrs(request).unwrap();
    assert!(
        report.rejected_attrs.is_empty(),
        "{:?}",
        report.rejected_attrs
    );
    assert_eq!(report.accepted_attrs.len(), 1);
}

fn replay(runtime: &MemoryRuntime) -> Vec<String> {
    let result = runtime
        .replay_transcript(MemoryTranscriptReplayRequest {
            memory_space_id: runtime.memory_space_id().into(),
            channel_id: CHANNEL.into(),
            conversation_id: CONVERSATION.into(),
            view: TranscriptReplayView::HostUi,
            cursor: None,
            limit: 32,
        })
        .unwrap();
    result
        .slice
        .turns
        .into_iter()
        .flat_map(|turn| turn.input_messages)
        .filter_map(|message| message.content)
        .collect()
}

fn read_only(path: &Path) -> Connection {
    Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap()
}

fn whole(runtime: &MemoryRuntime) -> Value {
    whole_with_policy(runtime, PRIVATE)
}

fn whole_with_policy(runtime: &MemoryRuntime, policy: MemorySpacePrivateMaterialPolicy) -> Value {
    let mut selected = request(runtime);
    selected.private_material_policy = policy;
    let archive = runtime.export_memory_space(selected).unwrap().archive;
    let bytes = archive.to_verified_bytes().unwrap();
    assert_eq!(
        MemorySpaceArchive::from_verified_bytes(&bytes).unwrap(),
        archive
    );
    serde_json::from_slice(&bytes).unwrap()
}

fn event_ids(envelope: &Value) -> BTreeSet<String> {
    let events = envelope["snapshot"]["events"].as_array().unwrap();
    let ids: BTreeSet<_> = events
        .iter()
        .map(|event| event["event_id"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(ids.len(), events.len());
    ids
}

fn output_dir(fixture: &Fixture) -> PathBuf {
    let output = fixture.root.join("output");
    fs::create_dir(&output).unwrap();
    output
}

fn entries(dir: &Path) -> BTreeSet<String> {
    fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect()
}

fn restore(
    runtime: &MemoryRuntime,
    archive: &Path,
    target: &Path,
) -> bm_core::Result<MemorySpaceArchiveStreamReport> {
    runtime.restore_memory_space_stream_to_new_sqlite(
        scope(runtime),
        PRIVATE,
        archive,
        target,
        |_| ControlFlow::Continue(()),
    )
}

fn exported(runtime: &MemoryRuntime, path: &Path) -> MemorySpaceArchiveStreamReport {
    runtime
        .export_memory_space_stream(request(runtime), path, |_| ControlFlow::Continue(()))
        .unwrap()
}

/// Compare the original canonical JSON of each authorized event without holding
/// the large event collection in memory. Mount-only events in the system scope
/// have a different physical owner and are recorded separately.
fn compare_events(
    source: &Path,
    restored: &Path,
    runtime: &MemoryRuntime,
    expected: &BTreeSet<String>,
) -> u64 {
    const SCOPE_EVENTS: &str = "SELECT event_id,event_json FROM bm_scoped_events
        WHERE space=?1 AND owner_kind='subject' AND owner=?2 AND subject=?2 ORDER BY sequence";
    let original = read_only(source);
    let target = read_only(restored);
    let scope = [runtime.memory_space_id(), runtime.subject_id()];
    let mut src = original.prepare(SCOPE_EVENTS).unwrap();
    let mut dst = target.prepare(SCOPE_EVENTS).unwrap();
    let mut source_rows = src.query(scope).unwrap();
    let mut restored_rows = dst.query(scope).unwrap();
    let mut bytes = 0;
    let mut count = 0;
    while let Some(row) = source_rows.next().unwrap() {
        let id = row.get_ref(0).unwrap().as_str().unwrap();
        if !expected.contains(id) {
            continue;
        }
        let received = restored_rows
            .next()
            .unwrap()
            .unwrap_or_else(|| panic!("missing event {id}"));
        assert_eq!(
            received.get_ref(0).unwrap().as_str().unwrap(),
            id,
            "source order"
        );
        let original = row.get_ref(1).unwrap().as_str().unwrap();
        assert_eq!(
            received.get_ref(1).unwrap().as_str().unwrap(),
            original,
            "event {id}"
        );
        bytes += original.len() as u64;
        count += 1;
    }
    assert_eq!(count, expected.len());
    assert!(
        restored_rows.next().unwrap().is_none(),
        "unexpected restored Subject event"
    );
    bytes
}

/// Locate frame boundaries independently, including a payload near the tail so
/// a corrupt input exercises rollback after the control image has been imported.
fn wire_layout(path: &Path) -> (u64, u64, u64) {
    let mut file = fs::File::open(path).unwrap();
    let mut magic = [0; 8];
    file.read_exact(&mut magic).unwrap();
    assert_eq!(&magic, b"BMSCOPE\x02");
    let mut frames = 0;
    let mut control_bytes = 0;
    let mut last_event = None;
    loop {
        let mut kind = [0; 1];
        file.read_exact(&mut kind).unwrap();
        if kind[0] == 255 {
            break;
        }
        let mut length = [0; 4];
        file.read_exact(&mut length).unwrap();
        let length = u32::from_be_bytes(length);
        assert!((1..=64 * 1024).contains(&length));
        let payload = file.seek(SeekFrom::Current(32)).unwrap();
        match kind[0] {
            1 | 2 | 5..=10 => control_bytes += u64::from(length),
            3 | 4 => last_event = Some(payload),
            _ => panic!("unknown archive frame"),
        }
        file.seek(SeekFrom::Current(i64::from(length))).unwrap();
        frames += 1;
    }
    assert_eq!(
        file.metadata().unwrap().len() - file.stream_position().unwrap(),
        56
    );
    (frames, control_bytes, last_event.expect("an event frame"))
}

#[test]
fn production_stream_matches_whole_archive_and_reopens_canonical_sources() {
    let fixture = Fixture::create();
    let runtime = open(&fixture.db(), Some(CONVERSATION));
    commit(&runtime, 1, RAW);
    let mut approved_text = vec![RAW.to_owned()];
    // The control image crosses a frame boundary while remaining small enough
    // for an independent comparison against the public whole-archive codec.
    for turn in 2..=18 {
        let text = format!("source {turn} {}", RAW.repeat(28));
        commit(&runtime, turn, &text);
        approved_text.push(text);
    }
    let other = other_subject(&fixture.db());
    assert_eq!(runtime.memory_space_id(), other.memory_space_id());
    assert_ne!(runtime.subject_id(), other.subject_id());
    commit(&other, 1, FOREIGN);
    assert_eq!(replay(&other), [FOREIGN]);
    project(&runtime, 1);
    let original = whole(&runtime);
    let expected = event_ids(&original);
    let archive = fixture.root.join("approved.bm");
    let source = exported(&runtime, &archive);
    assert!(!expected.is_empty());
    assert_eq!(source.events as usize, expected.len());
    let (frame_count, control_bytes, _) = wire_layout(&archive);
    assert_eq!(frame_count, source.frames);
    assert!(control_bytes > 64 * 1024 && frame_count > source.events + 1);
    assert!(!fs::read(&archive)
        .unwrap()
        .windows(FOREIGN.len())
        .any(|text| text == FOREIGN.as_bytes()));
    let target = fixture.root.join("restored.db");
    assert_eq!(restore(&runtime, &archive, &target).unwrap(), source);
    compare_events(&fixture.db(), &target, &runtime, &expected);
    let mounted = open(&target, Some(CONVERSATION));
    let loaded = whole(&mounted);
    assert_eq!(
        original["snapshot"]["json_docs"],
        loaded["snapshot"]["json_docs"]
    );
    assert_eq!(original["snapshot"]["blobs"], loaded["snapshot"]["blobs"]);
    assert_eq!(original["root"]["scope"], loaded["root"]["scope"]);
    assert_eq!(replay(&mounted), approved_text);
}

#[test]
fn public_stream_preserves_the_whole_public_archive_without_disclosing_transcript_owners() {
    let fixture = Fixture::create();
    let runtime = open(&fixture.db(), Some(CONVERSATION));
    commit(&runtime, 1, RAW);
    update_source_review(&runtime, 1);
    let other = other_subject(&fixture.db());
    commit(&other, 1, FOREIGN);

    let policy = MemorySpacePrivateMaterialPolicy::ExcludePrivate;
    let mut original = whole_with_policy(&runtime, policy);
    let expected = event_ids(&original);
    let mut selected = request(&runtime);
    selected.private_material_policy = policy;
    let archive = fixture.root.join("public.bm");
    let source = runtime
        .export_memory_space_stream(selected, &archive, |_| ControlFlow::Continue(()))
        .unwrap();
    assert_eq!(source.events as usize, expected.len());
    let bytes = fs::read(&archive).unwrap();
    for private in [RAW, FOREIGN] {
        assert!(!bytes
            .windows(private.len())
            .any(|s| s == private.as_bytes()));
    }
    let target = fixture.root.join("restored.db");
    let now = || {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs()
    };
    let before_restore = now();
    let restored = runtime
        .restore_memory_space_stream_to_new_sqlite(
            scope(&runtime),
            policy,
            &archive,
            &target,
            |_| ControlFlow::Continue(()),
        )
        .unwrap();
    assert_eq!(source, restored);
    let after_restore = now();
    compare_events(&fixture.db(), &target, &runtime, &expected);
    let reopened = open(&target, Some(CONVERSATION));
    // New-store timestamps belong to the destination. Establish them
    // independently of the export under test, including a cross-second restore.
    let (created, opened): (i64, i64) = read_only(&target)
        .query_row(
            "SELECT json_extract(manifest_json,'$.created_at_unix_secs'),
                    json_extract(manifest_json,'$.last_opened_at_unix_secs') FROM bm_schema",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    let created = u64::try_from(created).unwrap();
    let opened = u64::try_from(opened).unwrap();
    assert!((before_restore..=after_restore).contains(&created));
    assert!((created..=now()).contains(&opened));
    let manifest = &mut original["snapshot"]["schema_manifest"];
    manifest["created_at_unix_secs"] = created.into();
    manifest["last_opened_at_unix_secs"] = opened.into();
    assert_eq!(original, whole_with_policy(&reopened, policy));
    assert!(replay(&reopened).is_empty());
    assert_eq!(replay(&runtime), [RAW]);
}

#[test]
fn production_stream_rejects_tamper_truncation_cancel_scope_and_overwrite_without_residue() {
    let fixture = Fixture::create();
    let runtime = open(&fixture.db(), Some(CONVERSATION));
    commit(&runtime, 1, RAW);
    project(&runtime, 1);
    let archive = fixture.root.join("approved.bm");
    exported(&runtime, &archive);
    let output = output_dir(&fixture);
    let target = output.join("restored.db");
    let bytes = fs::read(&archive).unwrap();
    let (_, _, payload) = wire_layout(&archive);
    let mut tampered = bytes.clone();
    tampered[payload as usize] ^= 1;
    for (name, data) in [
        ("corrupt.bm", tampered.as_slice()),
        ("truncated.bm", &bytes[..bytes.len() - 16]),
    ] {
        let copy = fixture.root.join(name);
        fs::write(&copy, data).unwrap();
        let error = restore(&runtime, &copy, &target).unwrap_err();
        assert_eq!(error.stage(), "memory_space_archive_wire");
        assert!(entries(&output).is_empty());
    }
    let mut cancelled_export = false;
    assert!(runtime
        .export_memory_space_stream(request(&runtime), &output.join("cancelled.bm"), |events| {
            if events > 0 {
                cancelled_export = true;
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        })
        .unwrap_err()
        .to_string()
        .contains("cancelled"));
    assert!(cancelled_export && entries(&output).is_empty());
    let mut cancelled_import = false;
    assert!(runtime
        .restore_memory_space_stream_to_new_sqlite(
            scope(&runtime),
            PRIVATE,
            &archive,
            &target,
            |events| {
                if events > 0 {
                    cancelled_import = true;
                    ControlFlow::Break(())
                } else {
                    ControlFlow::Continue(())
                }
            }
        )
        .unwrap_err()
        .to_string()
        .contains("cancelled"));
    assert!(cancelled_import && entries(&output).is_empty());
    let foreign =
        MemoryArchiveScope::subject(runtime.memory_space_id(), "subject:another-owner").unwrap();
    let foreign_request = MemorySpaceExportRequest {
        scope: foreign.clone(),
        private_material_policy: PRIVATE,
    };
    let foreign_export = runtime
        .export_memory_space_stream(foreign_request, &output.join("foreign.bm"), |_| {
            ControlFlow::Continue(())
        })
        .unwrap_err();
    assert_eq!(foreign_export.stage(), "memory_runtime_archive_scope");
    let foreign_restore = runtime
        .restore_memory_space_stream_to_new_sqlite(foreign, PRIVATE, &archive, &target, |_| {
            ControlFlow::Continue(())
        })
        .unwrap_err();
    assert_eq!(foreign_restore.stage(), "memory_runtime_archive_scope");
    let shared = MemoryArchiveScope::shared_program(runtime.memory_space_id()).unwrap();
    let wrong_archive = runtime
        .restore_memory_space_stream_to_new_sqlite(shared, PRIVATE, &archive, &target, |_| {
            ControlFlow::Continue(())
        })
        .unwrap_err();
    assert_eq!(wrong_archive.stage(), "memory_archive_scope");
    let outsider = other_subject(&fixture.db());
    let foreign_file = restore(&outsider, &archive, &target).unwrap_err();
    assert_eq!(foreign_file.stage(), "memory_archive_scope");
    assert!(entries(&output).is_empty());
    fs::write(&target, b"preexisting destination").unwrap();
    assert!(restore(&runtime, &archive, &target).is_err());
    assert!(runtime
        .export_memory_space_stream(request(&runtime), &target, |_| ControlFlow::Continue(()))
        .is_err());
    assert_eq!(fs::read(&target).unwrap(), b"preexisting destination");
    assert_eq!(entries(&output), BTreeSet::from(["restored.db".to_owned()]));
}

#[test]
fn production_stream_releases_reader_before_slow_sink_and_rechecks_append_or_withdrawal() {
    for withdraw in [false, true] {
        let fixture = Fixture::create();
        let source = open(&fixture.db(), Some(CONVERSATION));
        commit(&source, 1, RAW);
        let other = open(&fixture.db(), Some(CONVERSATION));
        let out = output_dir(&fixture);
        let target = out.join("stale.bm");
        let mut wrote = false;
        let error = source
            .export_memory_space_stream(request(&source), &target, |events| {
                if events > 0 && !wrote {
                    assert!(!target.exists());
                    std::thread::scope(|threads| {
                        let writer = threads.spawn(|| {
                            if withdraw {
                                let report = other
                                    .request_transcript_lifecycle(
                                        MemoryTranscriptLifecycleRequest {
                                            memory_space_id: other.memory_space_id().into(),
                                            channel_id: CHANNEL.into(),
                                            conversation_id: CONVERSATION.into(),
                                            turn_id: Some("turn-1".into()),
                                            transition: TranscriptLifecycleTransition::DeleteRaw,
                                            reason: "withdraw archive source".into(),
                                        },
                                    )
                                    .unwrap();
                                assert_eq!(report.transcript.affected_turns, 1);
                            } else {
                                commit(&other, 2, "append during export");
                            }
                        });
                        std::thread::sleep(Duration::from_millis(30));
                        writer.join().unwrap();
                    });
                    wrote = true;
                }
                ControlFlow::Continue(())
            })
            .unwrap_err();
        assert!(wrote);
        assert!(error.to_string().contains("source changed"));
        assert!(entries(&out).is_empty());
        let visible = replay(&source);
        if withdraw {
            assert!(!visible.iter().any(|text| text == RAW));
        } else {
            assert_eq!(visible, [RAW, "append during export"]);
        }
        let fresh = exported(&source, &target);
        assert!(fresh.frames > 1);
    }
}

#[test]
#[ignore = "writes and restores more than 32 MiB of admitted SDK transcript attribute changes"]
fn production_stream_restores_more_than_32_mib_of_approved_history() {
    let fixture = Fixture::create();
    let runtime = open(&fixture.db(), Some(CONVERSATION));
    commit(&runtime, 1, RAW);
    update_source_review(&runtime, 1);
    let baseline = whole(&runtime);
    let mut ids = event_ids(&baseline);
    let connection = read_only(&fixture.db());
    let mut sequence: i64 = connection
        .query_row("SELECT max(sequence) FROM bm_event_log", [], |row| {
            row.get(0)
        })
        .unwrap();
    let mut lookup=connection.prepare("SELECT sequence,event_id,octet_length(event_json),json_extract(event_json,'$.payload.operation')
        FROM bm_scoped_events WHERE space=?1 AND owner_kind='subject' AND owner=?2 AND subject=?2 AND sequence>?3 ORDER BY sequence").unwrap();
    let mut history_bytes = 0u64;
    let mut next_progress = 8 * MIB;
    let start = Instant::now();
    let mut revision = 1;
    while history_bytes <= 32 * MIB {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        if runtime
            .runtime_resource_snapshot()
            .is_expired(now.saturating_add(5))
        {
            runtime.refresh_runtime_resource_snapshot().unwrap();
        }
        revision += 1;
        update_source_review(&runtime, revision);
        let previous = sequence;
        let mut rows = lookup
            .query(rusqlite::params![
                runtime.memory_space_id(),
                runtime.subject_id(),
                previous
            ])
            .unwrap();
        while let Some(row) = rows.next().unwrap() {
            sequence = row.get(0).unwrap();
            let id: String = row.get(1).unwrap();
            let size: i64 = row.get(2).unwrap();
            let operation: String = row.get(3).unwrap();
            assert_eq!(operation, "conversation.transcript_attrs.upsert");
            assert!(size > 0 && ids.insert(id));
            history_bytes += size as u64;
        }
        assert!(
            sequence > previous,
            "the committed attribute changed without a scoped audit event"
        );
        drop(rows);
        if revision == 2 {
            assert_eq!(
                ids,
                event_ids(&whole(&runtime)),
                "the ordinary archive must disclose this physical event family"
            );
        }
        if history_bytes >= next_progress {
            eprintln!(
                "generated {} approved history bytes in {:?}",
                history_bytes,
                start.elapsed()
            );
            next_progress += 8 * MIB;
        }
    }
    drop(lookup);
    drop(connection);
    let generated = start.elapsed();
    let path = fixture.root.join("large.bm");
    let began = Instant::now();
    let sent = exported(&runtime, &path);
    let export_time = began.elapsed();
    let (frames, control, _) = wire_layout(&path);
    assert_eq!(frames, sent.frames);
    assert!(control < MIB);
    assert_eq!(sent.events as usize, ids.len());
    assert!(sent.payload_bytes - control > 32 * MIB);
    assert!(fs::metadata(&path).unwrap().len() > sent.payload_bytes);
    let restored = fixture.root.join("new.db");
    let began = Instant::now();
    let received = restore(&runtime, &path, &restored).unwrap();
    let restore_time = began.elapsed();
    assert_eq!(sent, received);
    let actual = compare_events(&fixture.db(), &restored, &runtime, &ids);
    assert_eq!(actual, sent.payload_bytes - control);
    let mounted = open(&restored, Some(CONVERSATION));
    assert_eq!(replay(&mounted), [RAW]);
    eprintln!("approved_events={} original_event_bytes={} control_bytes={} frames={} file_bytes={} generate={generated:?} export={export_time:?} restore={restore_time:?}",ids.len(),actual,control,frames,fs::metadata(&path).unwrap().len());
}

#[path = "archive_stream/mounted.rs"]
mod mounted;

#[path = "archive_stream/public.rs"]
mod public;

#[path = "archive_stream/private_factual.rs"]
mod private_factual;
