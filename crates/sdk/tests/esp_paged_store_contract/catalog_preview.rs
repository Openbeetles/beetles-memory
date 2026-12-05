use super::*;

fn entry(rt: &MemoryRuntime) -> bm_core::memory::ConversationCatalogEntry {
    rt.list_conversations(MemoryConversationListRequest {
        channel_id: Some("chat".into()),
        view: TranscriptReplayView::HostUi,
        lifecycle: TranscriptCatalogLifecycle::ActiveOnly,
        limit: 1,
        cursor: None,
    })
    .unwrap()
    .page
    .conversations
    .pop()
    .unwrap()
}

fn around(
    rt: &MemoryRuntime,
    anchor: bm_core::memory::TranscriptAnchor,
) -> Result<MemoryTranscriptTimelineReport> {
    rt.query_transcript_timeline(MemoryTranscriptTimelineRequest {
        channel_id: "chat".into(),
        conversation_id: "long".into(),
        anchor: bm_core::memory::TranscriptTimelineAnchor::Around(anchor),
        limit: 1,
        cursor: None,
        view: TranscriptReplayView::HostUi,
    })
}

#[test]
fn catalog_locates_the_first_authorized_message_once_and_withdraws_the_anchor_on_mask_or_delete() {
    let flash = Arc::new(Flash::default());
    let fw = Arc::new(Firmware::default());
    let clock = Arc::new(TestClock(AtomicU64::new(1_800_000_001)));
    let rt = mount(handle(flash.clone(), fw.clone()).unwrap(), clock.clone());
    for i in 1..=96 {
        let mut source = turn(&rt, "long", i);
        source.turn.external_content_used = true;
        source.turn.input_messages[0].content = "current-turn-only visual".into();
        rt.finalize_turn(source).unwrap();
    }
    assert!(entry(&rt).preview.is_none());
    clock.0.fetch_add(200, SeqCst);
    let mut first = turn(&rt, "long", 97);
    let first_id = first.turn.turn_id.clone();
    first.turn.input_messages[0].content = "Later time. More text.".into();
    first.turn.input_messages[0].observed_at = 110;
    rt.finalize_turn(first).unwrap();
    clock.0.fetch_sub(100, SeqCst);
    let mut chronological = turn(&rt, "long", 98);
    let chrono_id = chronological.turn.turn_id.clone();
    chronological.turn.input_messages[0].content = "First lawful sentence! More text.".into();
    chronological.turn.input_messages[0].observed_at = 100;
    rt.finalize_turn(chronological).unwrap();
    let before = flash.reads.load(SeqCst);
    let listed = entry(&rt);
    let reads = flash.reads.load(SeqCst) - before;
    eprintln!(
        "{} catalog_preview_98_physical_file_reads={reads}",
        profile().as_str()
    );
    assert!(
        reads < 96,
        "one authorized source should not walk 96 ineligible turns: {reads}"
    );
    let preview = listed.preview.unwrap();
    assert_eq!(preview.text, "First lawful sentence!");
    assert_eq!(preview.anchor.locator.turn_sequence, 98);
    assert_eq!(preview.anchor.locator.turn_id, chrono_id);
    assert_eq!(preview.anchor.head_revision, listed.head_revision);
    assert_eq!(preview.anchor.head_digest, listed.head_digest);
    let target = &around(&rt, preview.anchor.clone()).unwrap().page.turns[0];
    assert_eq!(target.turn_id, chrono_id);
    assert_eq!(
        Some(&target.input_messages[0].message_id),
        preview.anchor.locator.message_id.as_ref()
    );

    let in_range = |start, end| {
        rt.query_transcript_timeline(MemoryTranscriptTimelineRequest {
            channel_id: "chat".into(),
            conversation_id: "long".into(),
            limit: 1,
            cursor: None,
            view: TranscriptReplayView::HostUi,
            anchor: bm_core::memory::TranscriptTimelineAnchor::FirstVisibleInRange(
                bm_core::memory::TranscriptUtcRange::new(start, end).unwrap(),
            ),
        })
        .unwrap()
        .page
        .turns
    };
    assert_eq!(in_range(90, 111)[0].turn_id, chrono_id);
    assert_eq!(in_range(101, 111)[0].turn_id, first_id);
    assert!(in_range(90, 100).is_empty());

    transition(&rt, TranscriptLifecycleTransition::Mask, Some(chrono_id));
    assert_eq!(
        around(&rt, preview.anchor).unwrap_err().stage(),
        "conversation_transcript_query_cursor_stale"
    );
    let next = entry(&rt).preview.unwrap();
    assert_eq!(next.text, "Later time.");
    assert_eq!(next.anchor.locator.turn_sequence, 97);
    transition(
        &rt,
        TranscriptLifecycleTransition::DeleteRaw,
        Some(first_id),
    );
    drop(rt);
    let rt = mount(handle(flash, fw).unwrap(), clock);
    assert!(entry(&rt).preview.is_none());
    assert!(around(&rt, next.anchor).is_err());
}
