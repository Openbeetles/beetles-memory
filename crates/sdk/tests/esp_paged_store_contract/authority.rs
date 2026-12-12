use super::*;

fn builder(store: MemoryStoreHandle, owner: &str) -> MemoryRuntimeBuilder {
    MemoryRuntime::builder()
        .identity(MemoryIdentity::new("agent", owner).unwrap())
        .scope(
            MemoryScope::new("chat", "test")
                .unwrap()
                .with_conversation_id("long")
                .unwrap(),
        )
        .clock(Arc::new(TestClock(AtomicU64::new(1_800_000_001))))
        .store(store)
}

fn open(flash: &Arc<Flash>) -> MemoryStoreHandle {
    handle(flash.clone(), Arc::new(Firmware::default())).unwrap()
}

#[test]
fn builder_cannot_replace_durable_authority_or_introduce_another_space() {
    let flash = Arc::new(Flash::default());
    let store = open(&flash);
    let runtime = builder(store.clone(), "owner").build().unwrap();
    let root = store
        .subject_authority_root(runtime.memory_space_id())
        .unwrap()
        .unwrap();
    assert_eq!(root.revision, 1);
    let mut changed = root.registry.clone();
    changed
        .upsert_subject(SubjectDescriptor::agent_persona("extra", "Extra"))
        .unwrap();
    let before = flash.writes.load(SeqCst);
    assert!(builder(open(&flash), "owner")
        .subject_registry(changed)
        .build()
        .is_err());
    assert!(builder(open(&flash), "other").build().is_err());
    assert_eq!(flash.writes.load(SeqCst), before);
    let other = SubjectRegistry::single_agent_default("other", "agent").unwrap();
    store.initialize_subject_registry(other).unwrap();
    builder(open(&flash), "other").build().unwrap();
    assert_eq!(
        store
            .subject_authority_root(runtime.memory_space_id())
            .unwrap(),
        Some(root)
    );
    runtime.finalize_turn(turn(&runtime, "long", 1)).unwrap();
}

#[test]
fn independent_handles_serialize_registry_changes_and_reject_stale_runtime() {
    let flash = Arc::new(Flash::default());
    let store = open(&flash);
    let runtime = builder(store.clone(), "owner").build().unwrap();
    runtime.finalize_turn(turn(&runtime, "long", 1)).unwrap();
    let root = store
        .subject_authority_root(runtime.memory_space_id())
        .unwrap()
        .unwrap();
    let start = std::sync::Barrier::new(2);
    let attempt = |id: &str| {
        let h = open(&flash);
        let mut changed = root.registry.clone();
        changed
            .upsert_subject(SubjectDescriptor::agent_persona(id, id))
            .unwrap();
        start.wait();
        h.compare_exchange_subject_registry(&root, changed)
    };
    let winner = std::thread::scope(|scope| {
        let a = scope.spawn(|| attempt("first"));
        let b = scope.spawn(|| attempt("second"));
        let outcomes = [a.join().unwrap(), b.join().unwrap()];
        assert_eq!(outcomes.iter().filter(|r| r.is_ok()).count(), 1);
        outcomes.into_iter().find_map(Result::ok).unwrap()
    });
    assert_eq!(winner.revision, 2);
    let before = flash.writes.load(SeqCst);
    assert!(runtime.finalize_turn(turn(&runtime, "long", 2)).is_err());
    assert!(runtime
        .list_conversations(MemoryConversationListRequest {
            channel_id: None,
            view: TranscriptReplayView::HostUi,
            lifecycle: TranscriptCatalogLifecycle::ActiveOnly,
            limit: 1,
            cursor: None,
        })
        .is_err());
    assert!(store
        .compare_exchange_subject_registry(&root, root.registry.clone())
        .is_err());
    assert_eq!(flash.writes.load(SeqCst), before);
    drop(runtime);
    drop(store);
    let reopened = open(&flash);
    assert_eq!(
        reopened
            .subject_authority_root(&root.registry.memory_space_id)
            .unwrap(),
        Some(winner.clone())
    );
    let current = builder(reopened.clone(), "owner").build().unwrap();
    assert_eq!(replay(&current, "long", 8, None).slice.turns.len(), 1);
    let mut suspended = winner.registry.clone();
    let mut actor = suspended.subject(current.subject_id()).unwrap().clone();
    actor.lifecycle_state = SubjectLifecycleState::Suspended;
    suspended.upsert_subject(actor).unwrap();
    reopened
        .compare_exchange_subject_registry(&winner, suspended)
        .unwrap();
    assert!(builder(open(&flash), "owner").build().is_err());
    assert!(builder(open(&flash), "owner")
        .subject_registry(winner.registry)
        .build()
        .is_err());
}

#[test]
fn interrupted_registry_update_publishes_both_registration_and_root_or_neither() {
    for (cut, committed) in [
        (Cut::PartialPage, false),
        (Cut::TornSeal, false),
        (Cut::Sealed, true),
        (Cut::SwitchedRoot, false),
    ] {
        let flash = Arc::new(Flash::default());
        let store = open(&flash);
        let runtime = builder(store.clone(), "owner").build().unwrap();
        let old = store
            .subject_authority_root(runtime.memory_space_id())
            .unwrap()
            .unwrap();
        let mut changed = old.registry.clone();
        changed
            .upsert_subject(SubjectDescriptor::agent_persona("added", "Added"))
            .unwrap();
        let expected = if committed {
            old.next(changed.clone()).unwrap()
        } else {
            old.clone()
        };
        flash.arm(cut);
        assert_eq!(
            store
                .compare_exchange_subject_registry(&old, changed)
                .unwrap_err()
                .stage(),
            "test_power_cut"
        );
        let before = flash.writes.load(SeqCst);
        let read = runtime.list_conversations(MemoryConversationListRequest {
            channel_id: None,
            view: TranscriptReplayView::HostUi,
            lifecycle: TranscriptCatalogLifecycle::ActiveOnly,
            limit: 1,
            cursor: None,
        });
        assert_eq!(read.is_err(), committed);
        drop(runtime);
        drop(store);
        let reopened = open(&flash);
        assert_eq!(
            reopened
                .subject_authority_root(&old.registry.memory_space_id)
                .unwrap(),
            Some(expected)
        );
        assert_eq!(flash.writes.load(SeqCst), before);
    }
}

#[test]
fn restoring_identical_registry_content_does_not_restore_old_learning_authority() {
    let flash = Arc::new(Flash::default());
    let store = open(&flash);
    let rt = builder(store.clone(), "owner").build().unwrap();
    let old = rt.learning_service_status_authority().unwrap();
    let first = store
        .subject_authority_root(rt.memory_space_id())
        .unwrap()
        .unwrap();
    let mut edited = first.registry.clone();
    let mut actor = edited.subject(rt.subject_id()).unwrap().clone();
    actor.display_name = "Changed name".into();
    edited.upsert_subject(actor).unwrap();
    let second = store
        .compare_exchange_subject_registry(&first, edited)
        .unwrap();
    let third = store
        .compare_exchange_subject_registry(&second, first.registry.clone())
        .unwrap();
    assert_eq!(first.registry, third.registry);
    assert!(rt.learning_service_status_authority().is_err());
    let current = builder(store, "owner").build().unwrap();
    assert_ne!(old, current.learning_service_status_authority().unwrap());
}
