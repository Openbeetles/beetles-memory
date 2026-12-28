use super::*;

#[test]
fn sqlite_compact_purges_deleted_text_and_overflow_preserves_live_message() {
    let (root, db, rt) = fresh_runtime("compact");
    let cfg = StoreBackendConfig::sqlite(&db, native_profile()).unwrap();
    let key = conv_key("retention");
    let markers = [
        "a1d6e290".repeat(8),
        "ed7b5ae0".repeat(8),
        "cc2345b1".repeat(8),
    ];
    let wal_path = {
        let mut s = db.as_os_str().to_os_string();
        s.push("-wal");
        std::path::PathBuf::from(s)
    };
    let shm_path = {
        let mut s = db.as_os_str().to_os_string();
        s.push("-shm");
        std::path::PathBuf::from(s)
    };
    let contains_in_main = |needle: &str| {
        std::fs::read(&db)
            .unwrap()
            .windows(needle.len())
            .any(|w| w == needle.as_bytes())
    };
    let contains_on_disk = |needle: &str| {
        contains_in_main(needle)
            || std::fs::read(&wal_path)
                .map(|bytes| bytes.windows(needle.len()).any(|w| w == needle.as_bytes()))
                .unwrap_or(false)
    };
    for (id, body) in [
        ("raw", markers[0].clone()),
        (
            "overflow",
            format!(
                "{} {} {}",
                "padding ".repeat(4100),
                markers[1],
                "tail ".repeat(2800)
            ),
        ),
        ("live", markers[2].clone()),
    ] {
        let mut begin = v34_begin(&key, id);
        let TranscriptItemInput::UserMessage { text, .. } = &mut begin.initial_items[0] else {
            unreachable!()
        };
        *text = body;
        let inserted = rt.begin_turn(begin).unwrap();
        if id == "overflow" {
            let TranscriptItemPayload::UserMessage(message) = &inserted.items[0].payload else {
                unreachable!()
            };
            assert!(matches!(message.text, TextBodyRef::BlobBacked { .. }));
        }
        v34_finish(&rt, &key, id);
    }
    for marker in &markers {
        assert!(contains_on_disk(marker));
    }
    for id in ["raw", "overflow"] {
        rt.transition_transcript_lifecycle(
            &key,
            &TranscriptLifecycleGranularity::Turn { turn_id: id.into() },
            TranscriptLifecycleTransition::DeleteRaw,
        )
        .unwrap();
        rt.verify_transcript_raw_deleted(&key, id).unwrap();
    }
    drop(rt);
    for _ in 0..2 {
        let report = MemoryStoreHandle::compact_sqlite(&cfg).unwrap();
        assert!(report.checkpointed);
        assert!(!wal_path.exists());
        assert!(!shm_path.exists());
        let freelist: i64 =
            rusqlite::Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
                .unwrap()
                .query_row("PRAGMA freelist_count", [], |r| r.get(0))
                .unwrap();
        assert_eq!(freelist, 0);
        assert!(!contains_in_main(&markers[0]));
        assert!(!contains_in_main(&markers[1]));
        assert!(contains_in_main(&markers[2]));
        assert!(MemoryStoreHandle::verify_sqlite(&cfg).unwrap().is_valid());
    }
    let rt = open_runtime(&db, SUBJECT, 20_010);
    for id in ["raw", "overflow"] {
        rt.verify_transcript_raw_deleted(&key, id).unwrap();
    }
    drop(rt);
    std::fs::remove_dir_all(root).unwrap();
}
