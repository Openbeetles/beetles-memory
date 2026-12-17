use super::*;
use bm_sdk::{
    CanonicalTurnDelta, ConversationScope, IngressKind, MemoryConversationListRequest,
    MemoryTurnDeliveryStatus, MemoryTurnFinalizeRequest, MemoryTurnProtocol, MemoryTurnSource,
    PostTurnLearningInputV3, PressureLevel, RuntimeLifecycleModeInput, TranscriptAssistantMessage,
    TranscriptCatalogLifecycle, TranscriptInputMessage, TranscriptReplayView,
};

fn seed_conversation(store: MemoryStoreHandle, chat: &str) {
    let runtime = MemoryRuntime::builder()
        .store(store)
        .identity(MemoryIdentity::new("capacity-agent", "capacity-owner").unwrap())
        .scope(MemoryScope::new("test", chat).unwrap())
        .clock(Arc::new(SystemMemoryClock))
        .audit_sink(Arc::new(NoopMemoryAuditSink))
        .build()
        .unwrap();
    let turn = CanonicalTurnDelta {
        turn_id: format!("turn-{chat}"),
        conversation: ConversationScope {
            channel: "test".into(),
            chat_id: chat.into(),
            conversation_id: None,
        },
        subject: runtime.subject_id().into(),
        delivery_status: MemoryTurnDeliveryStatus::Delivered,
        source: MemoryTurnSource {
            ingress: IngressKind::User,
            channel: "test".into(),
            protocol: MemoryTurnProtocol::Native,
            provider: None,
            endpoint: None,
            model_alias: None,
            model_resolved: None,
            request_id: None,
            client_conversation_hint: None,
        },
        actor: None,
        input_messages: vec![TranscriptInputMessage::user(chat)],
        assistant_messages: vec![TranscriptAssistantMessage::complete(
            TranscriptInputMessage::assistant("reply"),
        )],
        tool_observations: vec![],
        external_content_used: false,
        candidate_ids: vec![],
    };
    let report = runtime
        .finalize_turn(MemoryTurnFinalizeRequest {
            turn,
            learning: PostTurnLearningInputV3::empty(),
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
        })
        .unwrap();
    assert!(report.transcript_commit.unwrap().committed);
}

#[test]
fn expired_cursor_keys_allow_scoped_read_only_pagination_without_persistent_events() {
    let medium = Arc::new(QuotaDirectory::new());
    {
        let store = open_handle(&medium).unwrap();
        seed_conversation(store.clone(), "read-only-one");
        seed_conversation(store.clone(), "read-only-two");
        store
            .initialize_subject_registry(
                bm_sdk::SubjectRegistry::single_agent_default("different-owner", "capacity-agent")
                    .unwrap(),
            )
            .unwrap();
    }
    let path = medium.root.join("memory.db");
    assert_eq!(Connection::open(&path).unwrap().execute(
        "UPDATE bm_kv_rows SET value_json = json_set(value_json, '$.current.created_at', 1, '$.current.expires_at', 2)
         WHERE namespace = 'conversation_transcript_query_keyring_private'", [],
    ).unwrap(), 1);
    let blocker = medium.root.join("other-user-data");
    std::fs::File::create(&blocker)
        .unwrap()
        .set_len(medium.available_bytes() - RESERVE_BYTES)
        .unwrap();
    let image = std::fs::read(&path).unwrap();
    let db = observer(&medium);
    let version = data_version(&db);
    let store = open_handle(&medium).unwrap();
    let runtime = runtime_on(store.clone());
    let other = runtime_for_owner(store, "different-owner");
    let query = |cursor| MemoryConversationListRequest {
        channel_id: None,
        lifecycle: TranscriptCatalogLifecycle::ActiveOnly,
        limit: 1,
        cursor,
        view: TranscriptReplayView::HostUi,
    };
    let first = runtime.list_conversations(query(None)).unwrap();
    assert!(first.lifecycle_report.audit_event_id.is_none());
    assert_eq!(first.page.conversations.len(), 1);
    let cursor = first.page.next_cursor.unwrap();
    assert!(other
        .list_conversations(query(None))
        .unwrap()
        .page
        .conversations
        .is_empty());
    assert!(other
        .list_conversations(query(Some(cursor.clone())))
        .is_err());
    let last = runtime
        .list_conversations(query(Some(cursor.clone())))
        .unwrap();
    assert!(last.lifecycle_report.audit_event_id.is_none());
    assert_eq!(last.page.conversations.len(), 1);
    assert_ne!(
        first.page.conversations[0].key,
        last.page.conversations[0].key
    );
    assert!(last.page.next_cursor.is_none());
    drop((runtime, other));
    let reopened = open_runtime(&medium);
    assert!(reopened.list_conversations(query(Some(cursor))).is_err());
    assert_eq!(
        reopened
            .list_conversations(query(None))
            .unwrap()
            .page
            .conversations[0]
            .key,
        first.page.conversations[0].key
    );
    assert_eq!(std::fs::read(&path).unwrap(), image);
    assert_eq!(data_version(&db), version);
}
