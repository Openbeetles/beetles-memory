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
    let contains = |needle: &str| {
        std::fs::read(&db)
            .unwrap()
            .windows(needle.len())
            .any(|w| w == needle.as_bytes())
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
        assert!(contains(marker));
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
        assert!(report.verified);
        assert_eq!(report.freelist_after, 0);
        assert!(!contains(&markers[0]));
        assert!(!contains(&markers[1]));
        assert!(contains(&markers[2]));
        assert!(MemoryStoreHandle::verify_sqlite(&cfg).unwrap().is_valid());
    }
    let rt = open_runtime(&db, SUBJECT, 20_010);
    for id in ["raw", "overflow"] {
        rt.verify_transcript_raw_deleted(&key, id).unwrap();
    }
    drop(rt);
    std::fs::remove_dir_all(root).unwrap();
}
