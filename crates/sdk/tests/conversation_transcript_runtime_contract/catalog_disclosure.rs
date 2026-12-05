use super::*;

#[test]
fn catalog_and_search_cursors_ignore_private_only_turns_in_a_public_view() {
    let profile = support::host_test_profile();
    let runtime = test_runtime_with_scope_and_subject(
        empty_store_platform(profile),
        profile,
        "llm.gateway",
        "chat-a",
        "subject-default",
    );
    let write =
        |conversation: &str, id: &str, timestamp: u64, private_user: bool, user_only: bool| {
            let mut turn = finalize_request("蓝鲸", "蓝鲸").turn;
            turn.turn_id = id.into();
            turn.conversation.conversation_id = Some(conversation.into());
            turn.input_messages[0].observed_at = timestamp;
            turn.assistant_messages[0].message.observed_at = timestamp;
            if private_user {
                turn.input_messages[0].authority = MemoryEvidenceAuthority::PrivateGardenInternal;
            }
            if user_only {
                turn.delivery_status = MemoryTurnDeliveryStatus::UserOnly;
                turn.assistant_messages.clear();
            }
            runtime
                .commit_transcript(MemoryTranscriptCommitRequest {
                    turn,
                    host_refs: vec![],
                })
                .unwrap();
        };
    write("alpha", "mixed", 10, true, false);
    write("beta", "public", 11, false, false);
    let list = |view, cursor, limit| {
        runtime
            .list_conversations(MemoryConversationListRequest {
                channel_id: None,
                lifecycle: TranscriptCatalogLifecycle::ActiveOnly,
                limit,
                cursor,
                view,
            })
            .unwrap()
            .page
    };
    let search = |range, cursor| {
        runtime
            .search_transcripts(MemoryTranscriptSearchRequest {
                scope: MemoryTranscriptSearchScope::MountedSubject { channel_id: None },
                query_text: "蓝鲸".into(),
                range,
                sort: TranscriptSearchSort::ObservedAtDescending,
                lifecycle: TranscriptSearchLifecycle::ActiveOnly,
                limit: 1,
                cursor,
                view: TranscriptReplayView::HostUi,
            })
            .unwrap()
            .page
    };
    let before_private = list(TranscriptReplayView::HostUi, None, 8);
    let public = list(TranscriptReplayView::HostUi, None, 1);
    assert!(public.has_more);
    let first_hit = search(None, None);
    let original_alpha = search(Some(TranscriptUtcRange::new(10, 11).unwrap()), None).hits;
    assert!(first_hit.has_more);
    write("hidden", "private", 12, true, true);
    write("alpha", "hidden-in-mixed", 13, true, true);
    let second = list(TranscriptReplayView::HostUi, public.next_cursor, 1);
    assert_eq!(second.conversations.len(), 1);
    assert!(!second.has_more);
    let all = list(TranscriptReplayView::HostUi, None, 8);
    assert_eq!(before_private, all);
    assert_eq!(all.conversations.len(), 2);
    let alpha = all
        .conversations
        .iter()
        .find(|c| c.key.conversation_id == "alpha")
        .unwrap();
    assert_eq!(
        (alpha.visible_turn_count, alpha.visible_message_count),
        (1, 1)
    );
    assert_eq!(
        (
            alpha.first_visible_observed_at,
            alpha.last_visible_observed_at
        ),
        (Some(10), Some(10))
    );
    let raw = list(TranscriptReplayView::RawOwnerOnly, None, 8);
    assert_eq!(raw.conversations.len(), 3);
    let alpha = raw
        .conversations
        .iter()
        .find(|c| c.key.conversation_id == "alpha")
        .unwrap();
    assert_eq!(
        (alpha.visible_turn_count, alpha.visible_message_count),
        (2, 3)
    );
    let more_hits = search(None, first_hit.next_cursor);
    assert_eq!(more_hits.hits.len(), 1);
    let result = search(Some(TranscriptUtcRange::new(10, 11).unwrap()), None);
    assert_eq!(result.hits, original_alpha);
    assert_eq!(result.hits.len(), 1);
    assert_eq!(result.hits[0].locator.key.conversation_id, "alpha");
    assert!(!result.has_more);
}

#[test]
fn catalog_id_resolution_time_range_preview_and_revocation_share_the_disclosed_source() {
    let profile = support::host_test_profile();
    let platform = empty_store_platform(profile);
    let mount = |channel| {
        test_runtime_with_scope_and_subject(
            platform.clone(),
            profile,
            channel,
            "chat-a",
            "subject-default",
        )
    };
    let runtime = mount("first");
    let other = mount("second");
    let write = |runtime: &bm_sdk::MemoryRuntime,
                 channel: &str,
                 id: &str,
                 at,
                 text: &str,
                 hidden,
                 current_only| {
        let mut turn = finalize_request(text, "").turn;
        turn.turn_id = id.into();
        turn.conversation.channel = channel.into();
        turn.source.channel = channel.into();
        turn.conversation.conversation_id = Some("shared".into());
        turn.delivery_status = MemoryTurnDeliveryStatus::UserOnly;
        turn.assistant_messages.clear();
        turn.external_content_used = current_only;
        turn.input_messages[0].observed_at = at;
        if hidden {
            turn.input_messages[0].authority = MemoryEvidenceAuthority::PrivateGardenInternal;
        }
        runtime
            .commit_transcript(MemoryTranscriptCommitRequest {
                turn,
                host_refs: vec![],
            })
            .unwrap();
    };
    let view = TranscriptReplayView::ModelContext;
    let locate = |id| runtime.resolve_conversation_id(id, view).unwrap();
    write(&other, "second", "hidden", 21, "私域原文", true, false);
    assert_eq!(locate("shared"), locate("absent"));
    write(
        &runtime,
        "first",
        "later",
        90,
        "晚到窗口。第二句。",
        false,
        false,
    );
    write(&runtime, "first", "current", 8, "只在本轮可见", false, true);
    write(
        &runtime,
        "first",
        "earlier",
        10,
        "可读的首句。隐去第二句。",
        false,
        false,
    );
    assert!(
        matches!(locate("shared"), bm_sdk::ConversationIdResolution::Unique { key } if key.channel_id == "first")
    );
    write(
        &other,
        "second",
        "other-public",
        89,
        "第二个渠道。",
        false,
        false,
    );
    let bm_sdk::ConversationIdResolution::Ambiguous { mut channel_ids } = locate("shared") else {
        panic!("both public channels must be returned")
    };
    channel_ids.sort();
    assert_eq!(channel_ids, ["first", "second"]);
    let list = |range: Option<(u64, u64)>, cursor, limit, view| {
        let request = MemoryConversationListRequest {
            channel_id: None,
            lifecycle: TranscriptCatalogLifecycle::ActiveOnly,
            limit,
            cursor,
            view,
        };
        match range {
            Some((lo, hi)) => runtime
                .list_conversations_in_range(request, TranscriptUtcRange::new(lo, hi).unwrap()),
            None => runtime.list_conversations(request),
        }
        .map(|report| report.page)
    };
    let timeline = |anchor, cursor, limit| {
        runtime.query_transcript_timeline(MemoryTranscriptTimelineRequest {
            channel_id: "first".into(),
            conversation_id: "shared".into(),
            view,
            anchor,
            cursor,
            limit,
        })
    };
    assert!(list(Some((20, 30)), None, 8, view)
        .unwrap()
        .conversations
        .is_empty());
    assert!(list(Some((8, 9)), None, 8, view).unwrap().conversations[0]
        .preview
        .is_none());
    assert_eq!(
        list(Some((89, 90)), None, 8, view).unwrap().conversations[0]
            .key
            .channel_id,
        "second"
    );
    let preview = list(None, None, 8, view)
        .unwrap()
        .conversations
        .into_iter()
        .find(|e| e.key.channel_id == "first")
        .unwrap()
        .preview
        .unwrap();
    assert_eq!(preview.text, "可读的首句。");
    assert_eq!(preview.anchor.locator.observed_at, 10);
    let opened = timeline(
        TranscriptTimelineAnchor::Around(preview.anchor.clone()),
        None,
        1,
    )
    .unwrap();
    assert_eq!(opened.page.turns[0].turn_id, "earlier");
    let from_time = timeline(
        TranscriptTimelineAnchor::FirstVisibleInRange(TranscriptUtcRange::new(9, 100).unwrap()),
        None,
        1,
    )
    .unwrap();
    assert_eq!(from_time.page.turns[0].turn_id, "earlier");
    let cursor = list(Some((9, 100)), None, 1, view)
        .unwrap()
        .next_cursor
        .unwrap();
    assert!(list(Some((10, 100)), Some(cursor.clone()), 1, view).is_err());
    assert!(list(
        Some((9, 100)),
        Some(cursor.clone()),
        1,
        TranscriptReplayView::RawOwnerOnly
    )
    .is_err());
    runtime
        .request_transcript_lifecycle(MemoryTranscriptLifecycleRequest {
            memory_space_id: runtime.memory_space_id().into(),
            channel_id: "first".into(),
            conversation_id: "shared".into(),
            turn_id: Some("earlier".into()),
            transition: TranscriptLifecycleTransition::Mask,
            reason: "withdraw preview".into(),
        })
        .unwrap();
    assert!(list(Some((9, 100)), Some(cursor), 1, view).is_err());
    assert!(timeline(TranscriptTimelineAnchor::Around(preview.anchor), None, 1).is_err());
    let after = list(None, None, 8, view)
        .unwrap()
        .conversations
        .into_iter()
        .find(|e| e.key.channel_id == "first")
        .unwrap()
        .preview
        .unwrap();
    assert_eq!(after.text, "晚到窗口。");
    assert_eq!(after.anchor.locator.turn_id, "later");
}
