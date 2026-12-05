use super::*;

#[test]
fn sqlite_catalog_changes_only_the_addressed_head_and_pages_ties_across_channels() {
    let root = temp_root("native-catalog");
    let file = root.join("memory.sqlite3");
    let platform = support::open_store(
        StoreBackendConfig::sqlite(&file, support::native_persistent_profile()).unwrap(),
    )
    .unwrap();
    let transcript = platform.conversation_transcript_store();
    let record = |channel: &str, id: &str, sequence: u64, now: u64| {
        let key = ConversationKey::new("space-store", channel, "same").unwrap();
        let mut delta = delta(id, "有界目录");
        delta.conversation.channel = channel.into();
        delta.conversation.conversation_id = Some("same".into());
        TranscriptTurnRecord::from_delta(&key, sequence, &delta, Vec::new(), now).unwrap()
    };
    for channel in ["beta", "alpha"] {
        transcript
            .append_turn(&record(channel, "turn", 1, 10))
            .unwrap();
    }
    let db = rusqlite::Connection::open(&file).unwrap();
    for (sql, expected_index) in [
        ("SELECT document_key FROM bm_transcript_messages WHERE space='space-store' AND subject='subject-store' AND channel='alpha' AND conversation='same' AND observed>='00000000000000000010' AND observed<'00000000000000000011' AND (observed,document_key)>('00000000000000000009','') ORDER BY observed,document_key LIMIT 8", "bm_messages_time"),
        ("SELECT sequence FROM bm_scoped_events WHERE space='space-store' AND owner_kind='subject' AND owner='subject-store' AND subject='subject-store' AND sequence>2 ORDER BY sequence LIMIT 8", "bm_event_scope_sequence"),
    ] {
        let mut statement = db.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
        let plan = statement.query_map([],|row|row.get::<_,String>(3)).unwrap()
            .collect::<rusqlite::Result<Vec<_>>>().unwrap().join(" | ");
        assert!(plan.contains(expected_index) && !plan.contains("TEMP B-TREE"),"{plan}");
    }
    let old_rows: i64 = db.query_row(
        "SELECT count(*) FROM bm_kv WHERE namespace IN ('conversation_transcript_catalog_pages','conversation_transcript_catalog_roots')", [], |r| r.get(0)
    ).unwrap();
    assert_eq!(
        old_rows, 0,
        "the SQLite writer still materialized legacy directory pages"
    );
    let count: i64 = db
        .query_row("SELECT count(*) FROM bm_transcript_catalog", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(count, 2);
    let mut query = TranscriptCatalogQuery {
        view: bm_core::memory::TranscriptReplayView::HostUi,
        memory_space_id: "space-store".into(),
        governance_context_digest: governance_context_digest("catalog-native"),
        channel_id: None,
        lifecycle: TranscriptCatalogLifecycle::ActiveOnly,
        limit: 1,
        cursor: None,
    };
    let first = transcript
        .list_conversation_catalog("subject-store", &query)
        .unwrap();
    assert_eq!(first.heads[0].key.channel_id, "beta");
    assert!(first.has_more);
    query.cursor = first.next_cursor;
    let second = transcript
        .list_conversation_catalog("subject-store", &query)
        .unwrap();
    assert_eq!(second.heads[0].key.channel_id, "alpha");
    assert!(!second.has_more);
    // The catalog is a view. Observe the physical rows so an identical rewrite is visible.
    db.execute_batch("CREATE TABLE observed_catalog_write(key TEXT NOT NULL)")
        .unwrap();
    let observed_operations = [
        ("INSERT", "NEW"),
        ("DELETE", "OLD"),
        ("UPDATE", "OLD"),
        ("UPDATE", "NEW"),
    ];
    for (action, row) in observed_operations {
        db.execute_batch(&format!(
            "CREATE TRIGGER observe_catalog_{action}_{row} AFTER {action} ON bm_kv_rows
             WHEN {row}.namespace = 'conversation_catalog_heads'
             BEGIN INSERT INTO observed_catalog_write VALUES ({row}.key); END;"
        ))
        .unwrap();
    }
    let next_turn = record("alpha", "second", 2, 20);
    assert!(transcript.append_turn(&next_turn).unwrap().committed);
    assert!(!transcript.append_turn(&next_turn).unwrap().committed);
    assert_eq!(
        transcript
            .list_conversation_catalog("subject-store", &query)
            .unwrap_err()
            .stage(),
        "conversation_transcript_query_cursor_stale"
    );
    let alpha_key: String = db
        .query_row(
            "SELECT document_key FROM bm_transcript_catalog WHERE channel='alpha'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let mut writes = db
        .prepare("SELECT DISTINCT key FROM observed_catalog_write")
        .unwrap();
    let touched = writes
        .query_map([], |row| row.get::<_, String>(0))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(touched, [alpha_key]);
    drop(writes);
    for (action, row) in observed_operations {
        db.execute_batch(&format!("DROP TRIGGER observe_catalog_{action}_{row}"))
            .unwrap();
    }
    db.execute_batch("DROP TABLE observed_catalog_write")
        .unwrap();
    query.cursor = None;
    let latest = transcript
        .list_conversation_catalog("subject-store", &query)
        .unwrap();
    assert_eq!(
        (&latest.heads[0].key.channel_id, latest.heads[0].turn_count),
        (&"alpha".to_owned(), 2)
    );
    for (channel, expected_index) in [
        (None, "bm_catalog_subject_order"),
        (Some("alpha"), "bm_catalog_channel_order"),
    ] {
        let clause = if channel.is_some() {
            " AND channel='alpha'"
        } else {
            ""
        };
        let ordering = if channel.is_some() {
            "activity DESC,conversation DESC"
        } else {
            "activity DESC,conversation DESC,channel DESC"
        };
        let sql=format!("EXPLAIN QUERY PLAN SELECT head FROM bm_transcript_catalog WHERE space='space-store' AND subject='subject-store' AND active{clause} ORDER BY {ordering} LIMIT 2");
        let mut statement = db.prepare(&sql).unwrap();
        let operations = statement
            .query_map([], |row| row.get::<_, String>(3))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap()
            .join(" ");
        assert!(operations.contains(expected_index), "{operations}");
        assert!(!operations.contains("TEMP B-TREE"), "{operations}");
    }
    drop(platform);
    drop(db);
    let reopened = support::open_store(
        StoreBackendConfig::sqlite(&file, support::native_persistent_profile()).unwrap(),
    )
    .unwrap();
    assert_eq!(
        reopened
            .conversation_transcript_store()
            .list_conversation_catalog("subject-store", &query)
            .unwrap()
            .heads,
        latest.heads
    );
    drop(reopened);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn sqlite_message_postings_match_memory_for_cjk_scope_and_half_open_time() {
    let root = temp_root("native-messages");
    let file = root.join("memory.sqlite3");
    let profile = support::native_persistent_profile();
    let mut outputs = Vec::new();
    for config in [
        StoreBackendConfig::in_memory(profile).unwrap(),
        StoreBackendConfig::sqlite(&file, profile).unwrap(),
    ] {
        let platform = support::open_store(config).unwrap();
        let transcript = platform.conversation_transcript_store();
        for (channel, at, authority) in [
            (
                "alpha",
                10,
                bm_core::memory::MemoryEvidenceAuthority::UserAsserted,
            ),
            (
                "beta",
                10,
                bm_core::memory::MemoryEvidenceAuthority::UserAsserted,
            ),
            (
                "end",
                11,
                bm_core::memory::MemoryEvidenceAuthority::UserAsserted,
            ),
            (
                "hidden",
                10,
                bm_core::memory::MemoryEvidenceAuthority::PrivateGardenInternal,
            ),
        ] {
            let key = ConversationKey::new("space-store", channel, "same").unwrap();
            let mut delta = delta("reused-turn", "标点，蓝鲸！cobalt");
            delta.conversation.channel = channel.into();
            delta.conversation.conversation_id = Some("same".into());
            delta.input_messages[0].authority = authority;
            let turn = TranscriptTurnRecord::from_delta(&key, 1, &delta, Vec::new(), at).unwrap();
            transcript.append_turn(&turn).unwrap();
        }
        for sort in [
            TranscriptSearchSort::ObservedAtDescending,
            TranscriptSearchSort::RelevanceThenObservedAt,
        ] {
            let mut query = TranscriptSearchQuery {
                scope: bm_core::memory::TranscriptSearchScope::MountedSubject {
                    memory_space_id: "space-store".into(),
                    channel_id: None,
                },
                governance_context_digest: governance_context_digest("native-message"),
                view: bm_core::memory::TranscriptReplayView::HostUi,
                range: Some(TranscriptUtcRange::new(10, 11).unwrap()),
                query: TranscriptSearchNormalizerV1::normalize("蓝鲸").unwrap(),
                sort,
                lifecycle: TranscriptSearchLifecycle::ActiveOnly,
                limit: 1,
                cursor: None,
            };
            let mut results = Vec::new();
            loop {
                let page = transcript
                    .search_transcript("subject-store", &query)
                    .unwrap();
                assert_eq!(page.candidates.len(), 1);
                assert_eq!(page.has_more, page.next_cursor.is_some());
                let candidate = &page.candidates[0];
                results.push((
                    candidate.record.key.channel_id.clone(),
                    candidate.message_id.clone(),
                    candidate.score,
                ));
                query.cursor = page.next_cursor;
                if query.cursor.is_none() {
                    break;
                }
            }
            assert_eq!(
                results
                    .iter()
                    .map(|r| r.0.as_str())
                    .collect::<std::collections::BTreeSet<_>>(),
                ["alpha", "beta"].into()
            );
            outputs.push(results);
        }
    }
    assert_eq!(&outputs[..2], &outputs[2..]);
    let db = rusqlite::Connection::open(&file).unwrap();
    let pages:i64=db.query_row("SELECT COUNT(*) FROM bm_kv WHERE namespace IN ('conversation_transcript_time_postings','conversation_transcript_time_roots','conversation_transcript_search_postings','conversation_transcript_search_roots','conversation_transcript_search_message_manifests')",[],|r|r.get(0)).unwrap();
    assert_eq!(pages, 0);
    let config = StoreBackendConfig::sqlite(&file, profile).unwrap();
    let clean = bm_sdk::MemoryStoreHandle::verify_sqlite(&config).unwrap();
    assert!(clean.is_valid(), "{:?}", clean.findings);
    let changed=db.execute("DELETE FROM bm_transcript_terms WHERE document_key=(SELECT document_key FROM bm_transcript_messages WHERE channel='alpha' AND json_extract(message,'$.message_sequence')=1)",[]).unwrap();
    assert!(changed > 0);
    let damaged = support::open_store(config.clone()).unwrap();
    let query = TranscriptSearchQuery {
        scope: bm_core::memory::TranscriptSearchScope::MountedSubject {
            memory_space_id: "space-store".into(),
            channel_id: None,
        },
        governance_context_digest: governance_context_digest("native-message"),
        view: bm_core::memory::TranscriptReplayView::HostUi,
        range: None,
        query: TranscriptSearchNormalizerV1::normalize("蓝鲸").unwrap(),
        sort: TranscriptSearchSort::ObservedAtDescending,
        lifecycle: TranscriptSearchLifecycle::ActiveOnly,
        limit: 16,
        cursor: None,
    };
    assert_eq!(
        damaged
            .conversation_transcript_store()
            .search_transcript("subject-store", &query)
            .unwrap_err()
            .stage(),
        "conversation_transcript_query_repair_required"
    );
    drop(damaged);
    let report = bm_sdk::MemoryStoreHandle::verify_sqlite(&config).unwrap();
    assert!(!report.is_valid());
    drop(db);
    std::fs::remove_dir_all(root).unwrap();
}
