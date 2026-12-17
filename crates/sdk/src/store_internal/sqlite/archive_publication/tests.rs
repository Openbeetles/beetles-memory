use super::*;
use crate::store_internal::event::{MemoryStoreEventKind, StoreEventScope};

mod crash;

#[test]
fn staged_events_remain_invisible_across_connections_until_complete_publication() {
    if crash::run_child() {
        return;
    }
    let path = std::env::temp_dir().join(format!(
        "bm-archive-epoch-{}-{}.sqlite",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let cfg =
        StoreBackendConfig::sqlite(&path, crate::ProfileId::native_dev_full().unwrap()).unwrap();
    let platform = crate::StorePlatform::open(cfg.clone()).unwrap();
    let engine = platform.sqlite_archive_source().unwrap();
    let reader = SqliteStoreEngine::open_with_capacity(&cfg, engine.capacity)
        .unwrap()
        .0;
    let scope = crate::StoreScopedProjectionScope::subject("staging-space", "subject-A").unwrap();
    let event = |subject: &str, id: String| {
        MemoryStoreEvent::new(
            id,
            MemoryStoreEventKind::MemoryMaintenance,
            StoreEventScope::system("stage-test")
                .with_memory_space("staging-space")
                .with_subject(subject),
            1,
        )
    };
    engine
        .append_event(event("subject-A", "old".into()))
        .unwrap();
    platform
        .append_restored_events(
            (1..256)
                .map(|i| event("subject-A", format!("retiring-{i}")))
                .collect(),
        )
        .unwrap();
    engine
        .append_event(event("subject-B", "neighbor".into()))
        .unwrap();
    engine
        .append_event(
            event("subject-A", "retained-evidence".into())
                .with_plane(crate::store_internal::procedural_feedback::EVENT_PLANE),
        )
        .unwrap();
    let initial_count = store_root::usage(&engine.connection.lock().unwrap())
        .unwrap()
        .event_count;
    let admission = platform.current_store_transaction_admission().unwrap();
    let source_stamp = reader.archive_stamp().unwrap();
    let stamp = engine.archive_target_stamp(&scope).unwrap();
    let id = engine
        .begin_archive_publication(&scope, stamp, &admission)
        .unwrap();
    let count = |e: &SqliteStoreEngine| {
        e.connection
            .lock()
            .unwrap()
            .query_row(
                "SELECT count(*) FROM bm_event_log WHERE event_id LIKE 'batch-%'",
                [],
                |r| r.get::<_, i64>(0),
            )
            .unwrap()
    };
    for start in (0..8200).step_by(128) {
        let page = (start..(start + 128).min(8200))
            .map(|i| event("subject-A", format!("batch-{i}")))
            .collect::<Vec<_>>();
        engine
            .stage_archive_events(id, &scope, stamp, &page, &admission)
            .unwrap();
        assert_eq!(count(&reader), 0);
        assert_eq!(reader.archive_stamp().unwrap(), source_stamp);
    }
    let scratch = path.with_extension("scratch");
    std::fs::create_dir(&scratch).unwrap();
    let (stored, carried) = engine
        .seal_archive_documents(
            id,
            &scope,
            stamp,
            (0, 0),
            crate::store_internal::ArchiveDocumentPolicy::Private {
                visual: false,
                retained_revisions_per_owner: 1,
            },
            &scratch,
            || platform.current_store_transaction_admission(),
        )
        .unwrap();
    assert_eq!(carried, 0);
    assert!(engine
        .publish_archive_documents(id, &scope, stamp, (stored, 0, 8199), &admission)
        .is_err());
    assert_eq!(count(&reader), 0);
    assert_eq!(reader.archive_stamp().unwrap(), source_stamp);
    crash::interrupt_and_recover(&cfg, &path, "publish");
    assert_eq!(count(&reader), 0);
    assert_eq!(reader.archive_stamp().unwrap(), source_stamp);
    let (published, io) = metered_vfs::changes::observe(|| {
        engine.publish_archive_documents(id, &scope, stamp, (stored, 0, 8200), &admission)
    });
    published.unwrap();
    let measured = |stage: &str, io: metered_vfs::changes::Counts| {
        let report = io
            .committed
            .expect("measured, successfully committed SQLite transaction");
        assert!(io.writes > 0 && io.syncs > 0 && report.rollback_journal_peak_bytes > 0);
        let unit = report.allocation_unit_bytes;
        assert!(
            report.peak_allocated_growth_bytes
                >= report.rollback_journal_peak_bytes.div_ceil(unit) * unit
        );
        assert_eq!(report.peak_allocated_growth_bytes % unit, 0);
        assert!(report.peak_allocated_growth_bytes <= report.available_growth_bytes);
        eprintln!("{stage}: journal={} B, main growth={} B, allocation unit={} B, peak allocated growth={} B",
            report.rollback_journal_peak_bytes,report.main_growth_bytes,unit,report.peak_allocated_growth_bytes);
    };
    measured("publish 8,200 staged events", io);
    std::fs::remove_dir(scratch).unwrap();
    assert_eq!(count(&reader), 8200);
    assert_ne!(reader.archive_stamp().unwrap(), source_stamp);
    let db = reader.connection.lock().unwrap();
    let sentinels:(bool,bool,i64)=db.query_row("SELECT EXISTS(SELECT 1 FROM bm_event_log WHERE event_id='old'),EXISTS(SELECT 1 FROM bm_event_log WHERE event_id='neighbor'),(SELECT event_rows FROM bm_store_root)",[],|r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).unwrap();
    assert_eq!(
        sentinels,
        (false, true, (initial_count - 256 + 8200) as i64)
    );
    assert!(db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM bm_event_log WHERE event_id='retained-evidence')",
            [],
            |r| r.get::<_, bool>(0)
        )
        .unwrap());
    drop(db);
    let retired = || {
        reader.connection.lock().unwrap().query_row("SELECT count(*) FROM bm_event_rows WHERE event_id='old' OR event_id LIKE 'retiring-%'", [], |r| r.get::<_,i64>(0)).unwrap()
    };
    assert_eq!(retired(), 256);
    crash::interrupt_and_recover(&cfg, &path, "reclaim");
    assert_eq!(retired(), 256);
    assert_eq!(count(&reader), 8200);
    let (reclaimed, io) =
        metered_vfs::changes::observe(|| engine.reclaim_archive_publications(&admission));
    assert!(reclaimed.unwrap());
    assert_eq!(retired(), 128);
    measured("reclaim 128 retired events", io);
    for _ in 0..6 {
        if !engine.reclaim_archive_publications(&admission).unwrap() {
            break;
        }
    }
    assert_eq!(retired(), 0);
    let physical = || {
        engine
            .connection
            .lock()
            .unwrap()
            .query_row("SELECT generation FROM bm_store_root", [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap()
    };
    let before = physical();
    assert!(!engine.reclaim_archive_publications(&admission).unwrap());
    assert_eq!(physical(), before);
    drop(reader);
    drop(platform);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn document_versions_publish_all_indexes_and_counts_together() {
    let db = Connection::open_in_memory().unwrap();
    store_root::install_schema(&db).unwrap();
    store_root::initialize(&db).unwrap();
    db.execute(
        "INSERT INTO bm_schema VALUES (?1,?2,(SELECT store_id FROM bm_store_root),'{}')",
        params![STORE_SCHEMA_ID, STORE_SCHEMA_VERSION],
    )
    .unwrap();
    db.execute(
        "INSERT INTO bm_kv(namespace,key,value_json) VALUES('test','same','1')",
        [],
    )
    .unwrap();
    db.execute(
        "INSERT INTO bm_archive_generations(address,expected_revision) VALUES('owner',1)",
        [],
    )
    .unwrap();
    db.execute("UPDATE bm_kv_rows SET removed=1 WHERE key='same'", [])
        .unwrap();
    db.execute("INSERT INTO bm_kv_rows(namespace,key,value_json,born) VALUES('test','same','2',1),('test','added','3',1)",[]).unwrap();
    let message = |term: &str| {
        serde_json::json!({"locator":{"key":{"memory_space_id":"s","channel_id":"c","conversation_id":"a"},"mounted_subject_id":"p","observed_at":17},
        "lifecycle":"active","redaction":"raw_available","terms":[term]}).to_string()
    };
    let old_term = "00000000000000000000000000000001";
    let new_term = "00000000000000000000000000000002";
    let edit_term = "00000000000000000000000000000003";
    db.execute(
        "INSERT INTO bm_kv(namespace,key,value_json) VALUES('conversation_message_index','m',?1)",
        [message(old_term)],
    )
    .unwrap();
    db.execute(
        "UPDATE bm_kv_rows SET removed=1 WHERE namespace='conversation_message_index'",
        [],
    )
    .unwrap();
    db.execute("INSERT INTO bm_kv_rows(namespace,key,value_json,born) VALUES('conversation_message_index','m',?1,1)",[message(new_term)]).unwrap();
    let terms = || {
        db.query_row("SELECT (SELECT group_concat(lower(hex(term))) FROM bm_visible_transcript_terms),(SELECT group_concat(lower(hex(term))||entries) FROM bm_visible_term_counts)",[],
        |r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?))).unwrap()
    };
    assert_eq!(terms(), (old_term.into(), format!("{old_term}1")));
    let read = || {
        db.query_row(
            "SELECT group_concat(value_json,'') FROM (SELECT value_json FROM bm_kv WHERE namespace='test' ORDER BY key)",
            [],
            |r| r.get::<_, String>(0),
        )
        .unwrap()
    };
    assert_eq!(read(), "1");
    db.execute(
        "UPDATE bm_archive_generations SET published=1 WHERE id=1",
        [],
    )
    .unwrap();
    assert_eq!(read(), "32");
    assert_eq!(terms(), (new_term.into(), format!("{new_term}1")));
    db.execute(
        archive_publication::PUT_JSON,
        params!["conversation_message_index", "m", message(edit_term)],
    )
    .unwrap();
    assert_eq!(terms(), (edit_term.into(), format!("{edit_term}1")));
    db.execute("UPDATE bm_kv SET value_json='4' WHERE key='same'", [])
        .unwrap();
    assert_eq!(read(), "34");
}
