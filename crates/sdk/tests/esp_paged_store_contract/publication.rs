use super::*;
struct Owner;
impl ShareController for Owner {
    fn authenticate(&mut self, id: &bm_core::memory::authorization::SubjectRef) -> Result<()> {
        assert_eq!(id.subject_id, primary_human_subject_id("owner"));
        Ok(())
    }
    fn confirm(&mut self, r: ShareReview<'_>) -> Result<()> {
        assert_eq!(
            r.text,
            if r.local_recall {
                "Bluewater schedule"
            } else {
                "input 1"
            }
        );
        Ok(())
    }
}
#[test]
fn approval_survives_flash_reopen_and_follows_source_deletion() {
    exercise_withdrawal(Some("id-173"), TranscriptLifecycleTransition::DeleteRaw);
}

#[test]
fn conversation_mask_withdraws_shared_hits_without_failing_recall() {
    exercise_withdrawal(None, TranscriptLifecycleTransition::Mask);
}

#[test]
fn conversation_delete_withdraws_shared_hits_without_failing_recall() {
    exercise_withdrawal(None, TranscriptLifecycleTransition::DeleteRaw);
}

fn exercise_withdrawal(turn_id: Option<&str>, transition: TranscriptLifecycleTransition) {
    let flash = Arc::new(Flash::default());
    let open = || handle(flash.clone(), Arc::new(Firmware::default())).unwrap();
    let store = open();
    let mut registry = SubjectRegistry::single_agent_default("owner", "agent").unwrap();
    registry
        .upsert_subject(SubjectDescriptor::agent_persona(
            default_agent_subject_id("b"),
            "B",
        ))
        .unwrap();
    store.initialize_subject_registry(registry).unwrap();
    let clock = Arc::new(TestClock(AtomicU64::new(1_800_000_001)));
    let actor = |name| {
        let mut s = SubjectScopedRuntime::single_agent_default("owner", name, None).unwrap();
        s.actor_subject_id = primary_human_subject_id("owner");
        s
    };
    let sender = |store: MemoryStoreHandle| {
        MemoryRuntime::builder()
            .identity(MemoryIdentity::new("agent", "owner").unwrap())
            .scoped_runtime(actor("agent"))
            .scope(
                MemoryScope::new("chat", "test")
                    .unwrap()
                    .with_conversation_id("long")
                    .unwrap(),
            )
            .clock(clock.clone())
            .store(store)
            .build()
            .unwrap()
    };
    let a = sender(store.clone());
    let recipient = |store: MemoryStoreHandle| {
        MemoryRuntime::builder()
            .identity(MemoryIdentity::new("b", "owner").unwrap())
            .scoped_runtime(actor("b"))
            .scope(MemoryScope::new("chat", "family").unwrap())
            .clock(clock.clone())
            .store(store)
            .build()
            .unwrap()
    };
    let b = recipient(store.clone());
    a.finalize_turn(turn(&a, "long", 1)).unwrap();
    let proposal = store
        .propose_share(
            &a,
            ShareDraft {
                operation_id: "family",
                conversation_id: "long",
                turn_id: "id-173",
                sequence: 1,
                recipients: &[&b],
                expires_at: 1_900_000_000,
                reason: "show one message",
            },
        )
        .unwrap();
    assert!(store.read_shared_message(&b, &proposal.id).is_err());
    let approval = store
        .decide_share(&a, &proposal, ShareAction::Approve, &mut Owner)
        .unwrap();
    let live = store
        .decide_share(&a, &approval, ShareAction::Publish, &mut Owner)
        .unwrap();
    let hits = |runtime: &MemoryRuntime| {
        runtime
            .recall(MemoryRecallRequest {
                query: "Bluewater".into(),
                limit: 3,
                tool_registry_refs: vec![],
                structured_query_facets: vec![],
                temporal_operation: MemoryRecallTemporalOperation::Current,
            })
            .unwrap()
            .shared_facts
    };
    let fact = store
        .propose_shared_fact(ShareFactDraft {
            operation_id: "family-schedule",
            sources: &[ShareSource {
                runtime: &a,
                conversation_id: "long",
                turn_id: "id-173",
                sequence: 1,
            }],
            recipients: &[&b],
            text: "Bluewater schedule",
            expires_at: 1_900_000_000,
            reason: "local schedule",
        })
        .unwrap();
    let approved = store
        .decide_share(&a, &fact, ShareAction::Approve, &mut Owner)
        .unwrap();
    assert!(hits(&b).is_empty());
    store
        .decide_share(&a, &approved, ShareAction::Publish, &mut Owner)
        .unwrap();
    assert!(hits(&a).is_empty());
    drop((store, a, b));
    let store = open();
    let a = sender(store.clone());
    let b = recipient(store.clone());
    assert_eq!(store.read_shared_message(&b, &live.id).unwrap(), "input 1");
    let recalled = hits(&b);
    assert_eq!(recalled.len(), 1);
    assert_eq!(recalled[0].text, "Bluewater schedule");
    a.request_transcript_lifecycle(MemoryTranscriptLifecycleRequest {
        memory_space_id: a.memory_space_id().into(),
        channel_id: "chat".into(),
        conversation_id: "long".into(),
        turn_id: turn_id.map(str::to_owned),
        transition,
        reason: "withdraw".into(),
    })
    .unwrap();
    assert!(store.read_shared_message(&b, &live.id).is_err());
    assert!(hits(&b).is_empty());
    drop((store, a, b));
    let store = open();
    let b = recipient(store.clone());
    assert!(store.read_shared_message(&b, &live.id).is_err());
    assert!(hits(&b).is_empty());
}
