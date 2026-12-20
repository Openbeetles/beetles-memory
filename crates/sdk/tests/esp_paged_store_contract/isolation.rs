use super::*;

fn mounted(store: MemoryStoreHandle, name: &str) -> MemoryRuntime {
    MemoryRuntime::builder()
        .identity(MemoryIdentity::new(name, "owner").unwrap())
        .scope(MemoryScope::new("chat", "same").unwrap())
        .clock(Arc::new(TestClock(AtomicU64::new(1_800_000_001))))
        .store(store)
        .build()
        .unwrap()
}

pub(super) fn fact(
    body: &str,
    visibility: Option<MemorySubjectVisibilityPolicy>,
) -> MemoryWriteRequest {
    MemoryWriteRequest::Candidates {
        candidates: vec![MemoryWriteCandidate {
            candidate_id: "personal-note".into(),
            target: MemoryCandidateTarget::LongTermMemory {
                kind: LongTermMemoryKind::Fact,
                topic: "calibration".into(),
            },
            authority: MemoryEvidenceAuthority::UserAsserted,
            long_term_subject_visibility: visibility,
            privacy: MemoryPrivacyClass::SharedWithSubject,
            content: MemoryCandidateContent::Text {
                topic: "calibration".into(),
                body: body.into(),
                keywords: vec![],
            },
            evidence_refs: vec!["sensor".into()],
            canonical_entities: vec![],
            semantic_judgment: None,
            governed_evidence_refs: vec![],
        }],
    }
}

pub(super) fn list(rt: &MemoryRuntime) -> MemoryLongTermListReport {
    rt.list_long_term_memory(MemoryLongTermListRequest {
        query: LongTermMemoryQuery::default(),
        cursor: None,
        limit: 10,
        view: MemoryLongTermControlView::HostUi,
    })
    .unwrap()
}

pub(super) fn detail(rt: &MemoryRuntime, id: &str) -> MemoryLongTermDetailReport {
    rt.get_long_term_memory(MemoryLongTermDetailRequest {
        target: MemoryLongTermTarget::RecordId(id.into()),
        view: MemoryLongTermControlView::HostUi,
    })
    .unwrap()
}

pub(super) fn control(operation: MemoryLongTermMutation) -> MemoryLongTermMutationRequest {
    MemoryLongTermMutationRequest {
        operation,
        reason: "check owner".into(),
        dry_run: false,
        mode_input: Default::default(),
    }
}

#[test]
fn private_facts_isolate_same_topic_control_and_tombstone() {
    let store = handle(Arc::new(Flash::default()), Arc::new(Firmware::default())).unwrap();
    let mut registry = SubjectRegistry::single_agent_default("owner", "a").unwrap();
    registry
        .upsert_subject(SubjectDescriptor::agent_persona(
            default_agent_subject_id("b"),
            "B",
        ))
        .unwrap();
    store.initialize_subject_registry(registry).unwrap();
    let a = mounted(store.clone(), "a");
    let b = mounted(store, "b");
    a.write(fact("alpha", None)).unwrap();
    assert_eq!(a.memory_space_id(), b.memory_space_id());
    let record = list(&a).records[0].record.clone();
    assert!(b
        .write(fact("foreign", Some(record.subject_visibility)))
        .is_err());
    let id = record.id;
    assert_eq!(detail(&a, &id).record.unwrap().content, "alpha");
    assert!(list(&b).records.is_empty());
    assert!(detail(&b, &id).record.is_none());
    let target = MemoryLongTermTarget::RecordId(id.clone());
    let delete = control(MemoryLongTermMutation::Delete {
        target: target.clone(),
    });
    assert!(!b.mutate_long_term_memory(delete.clone()).unwrap().accepted);
    assert!(a
        .mutate_long_term_memory(control(MemoryLongTermMutation::ChangeScope {
            target,
            source_scope: LongTermMemorySourceScope::User,
            subject_visibility: MemorySubjectVisibilityPolicy::AllSubjects,
        }))
        .is_err());
    assert!(b
        .write(fact(
            "forged",
            Some(MemorySubjectVisibilityPolicy::AllSubjects)
        ))
        .is_err());
    b.write(fact("beta", None)).unwrap();
    let b_id = list(&b).records[0].record.id.clone();
    assert_ne!(id, b_id);
    assert_eq!(detail(&a, &id).record.unwrap().content, "alpha");
    let op = "delete-calibration";
    assert!(matches!(
        a.mutate_long_term_memory_operation(op, delete.clone())
            .unwrap(),
        MemoryMutationExecution::Committed { .. }
    ));
    assert!(matches!(
        a.mutate_long_term_memory_operation(op, delete.clone())
            .unwrap(),
        MemoryMutationExecution::Replayed { .. }
    ));
    assert!(matches!(
        b.mutate_long_term_memory_operation(op, delete).unwrap(),
        MemoryMutationExecution::Rejected { .. }
    ));
    assert!(detail(&a, &id).tombstone.is_some());
    assert!(detail(&b, &id).tombstone.is_none());
    assert_eq!(detail(&b, &b_id).record.unwrap().content, "beta");
}

#[test]
fn skill_scope_access_precedes_lookup() {
    let rt = runtime(Arc::new(Flash::default()), Arc::new(Firmware::default()));
    let request = |id: &str| RuntimeSkillListRequest {
        owning_scope: RuntimeSkillOwningScope::Subject {
            mounted_subject_id: id.into(),
        },
        query: None,
        include_disabled: true,
        include_retired: true,
        limit: 8,
    };
    assert!(rt
        .list_runtime_skills(request(rt.subject_id()))
        .unwrap()
        .skills
        .is_empty());
    assert!(rt.list_runtime_skills(request("other")).is_err());
}

#[test]
fn upsert_cannot_widen_fact_privacy_in_one_batch_or_across_writes() {
    let rt = runtime(Arc::new(Flash::default()), Arc::new(Firmware::default()));
    let MemoryWriteRequest::Candidates { mut candidates } = fact("private", None) else {
        unreachable!()
    };
    let mut public = candidates[0].clone();
    public.privacy = MemoryPrivacyClass::PublicRuntime;
    public.candidate_id = "wider".into();
    candidates.push(public.clone());
    assert!(rt
        .write(MemoryWriteRequest::Candidates { candidates })
        .is_err());
    assert!(list(&rt).records.is_empty());
    rt.write(fact("private", None)).unwrap();
    assert!(rt
        .write(MemoryWriteRequest::Candidates {
            candidates: vec![public]
        })
        .is_err());
    assert_eq!(
        list(&rt).records[0].record.privacy,
        MemoryPrivacyClass::SharedWithSubject
    );
}

#[test]
fn transcript_heads_and_previews_reject_other_actors_on_the_same_mount() {
    let store = handle(Arc::new(Flash::default()), Arc::new(Firmware::default())).unwrap();
    let mut registry =
        SubjectRegistry::single_agent_default_with_user("owner", "agent", Some("alice")).unwrap();
    registry
        .upsert_subject(SubjectDescriptor::new(
            primary_human_subject_id("bob"),
            SubjectKind::HumanUser,
            "Bob",
            SubjectVisibility::Visible,
        ))
        .unwrap();
    store.initialize_subject_registry(registry).unwrap();
    let user = |id: &str| {
        let mut scope = SubjectScopedRuntime::single_agent_default("owner", "agent", None).unwrap();
        scope.actor_subject_id = primary_human_subject_id(id);
        MemoryRuntime::builder()
            .identity(MemoryIdentity::new("agent", "owner").unwrap())
            .scoped_runtime(scope)
            .scope(
                MemoryScope::new("chat", "test")
                    .unwrap()
                    .with_conversation_id("long")
                    .unwrap(),
            )
            .clock(Arc::new(TestClock(AtomicU64::new(1_800_000_001))))
            .store(store.clone())
            .build()
            .unwrap()
    };
    let a = user("alice");
    let b = user("bob");
    assert_eq!(a.subject_id(), b.subject_id());
    assert_eq!(a.memory_space_id(), b.memory_space_id());
    let blank = CreateConversationIntent {
        key: ConversationKey::new(a.memory_space_id(), "chat", "reserved").unwrap(),
        title: Some("before-first-turn".into()),
        external_thread_id: None,
        now_secs: 1_800_000_001,
    };
    a.create_conversation(blank.clone()).unwrap();
    assert!(b.read_conversation_meta(&blank.key).is_err());
    assert!(b.create_conversation(blank.clone()).is_err());
    assert!(b
        .update_conversation_meta(UpdateConversationMetaIntent {
            key: blank.key.clone(),
            title: Some(Some("hijack".into())),
            lifecycle: None,
            external_thread_id: None,
            now_secs: 1_800_000_002,
        })
        .is_err());
    let catalog = |rt: &MemoryRuntime| {
        rt.list_conversations(MemoryConversationListRequest {
            channel_id: None,
            view: TranscriptReplayView::HostUi,
            lifecycle: TranscriptCatalogLifecycle::ActiveOnly,
            limit: 8,
            cursor: None,
        })
        .unwrap()
        .page
        .conversations
    };
    let replay = |rt: &MemoryRuntime, cursor| {
        rt.replay_transcript(MemoryTranscriptReplayRequest {
            memory_space_id: rt.memory_space_id().into(),
            channel_id: "chat".into(),
            conversation_id: "long".into(),
            limit: 1,
            cursor,
            view: TranscriptReplayView::HostUi,
        })
    };
    let timeline = |rt: &MemoryRuntime| {
        rt.query_transcript_timeline(MemoryTranscriptTimelineRequest {
            channel_id: "chat".into(),
            conversation_id: "long".into(),
            limit: 1,
            cursor: None,
            view: TranscriptReplayView::HostUi,
            anchor: bm_core::memory::TranscriptTimelineAnchor::FirstVisibleInRange(
                bm_core::memory::TranscriptUtcRange::new(1, 2_000_000_000).unwrap(),
            ),
        })
    };
    a.finalize_turn(turn(&a, "long", 1)).unwrap();
    a.finalize_turn(turn(&a, "long", 2)).unwrap();
    assert!(catalog(&a)[0].preview.is_some());
    assert!(catalog(&b).is_empty());
    assert!(timeline(&a).is_ok());
    assert!(timeline(&b).is_err());
    let cursor = replay(&a, None).unwrap().next_cursor.unwrap();
    assert!(replay(&b, Some(cursor)).is_err());
    assert!(replay(&b, None).is_err());
    assert!(b
        .export_transcript(MemoryTranscriptExportRequest {
            memory_space_id: b.memory_space_id().into(),
            channel_id: "chat".into(),
            conversation_id: "long".into(),
            limit: 1,
            cursor: None,
        })
        .is_err());
    assert!(b
        .request_transcript_lifecycle(MemoryTranscriptLifecycleRequest {
            memory_space_id: b.memory_space_id().into(),
            channel_id: "chat".into(),
            conversation_id: "long".into(),
            turn_id: None,
            transition: TranscriptLifecycleTransition::Mask,
            reason: "foreign actor".into(),
        })
        .is_err());
    assert!(b.finalize_turn(turn(&b, "long", 3)).is_err());
    b.finalize_turn(turn(&b, "second", 1)).unwrap();
    assert_eq!(catalog(&b)[0].key.conversation_id, "second");
    assert_eq!(catalog(&a).len(), 1);
}

#[test]
fn narrowing_to_chat_blocks_scope_expansion_and_cross_chat_access() {
    let store = handle(Arc::new(Flash::default()), Arc::new(Firmware::default())).unwrap();
    let a = mounted(store.clone(), "a");
    a.write(fact("alpha", None)).unwrap();
    let record = list(&a).records[0].record.clone();
    let change = |source_scope| {
        control(MemoryLongTermMutation::ChangeScope {
            target: MemoryLongTermTarget::RecordId(record.id.clone()),
            source_scope,
            subject_visibility: record.subject_visibility.clone(),
        })
    };
    assert!(
        a.mutate_long_term_memory(change(LongTermMemorySourceScope::Chat))
            .unwrap()
            .accepted
    );
    assert!(a
        .mutate_long_term_memory(change(LongTermMemorySourceScope::User))
        .is_err());
    assert!(a.write(fact("widen", None)).is_err());
    assert_eq!(detail(&a, &record.id).record.unwrap().content, "alpha");
    let other = MemoryRuntime::builder()
        .identity(MemoryIdentity::new("a", "owner").unwrap())
        .scope(MemoryScope::new("chat", "another").unwrap())
        .clock(Arc::new(TestClock(AtomicU64::new(1_800_000_001))))
        .store(store)
        .build()
        .unwrap();
    assert!(detail(&other, &record.id).record.is_none());
    assert!(list(&other).records.is_empty());
    assert!(
        a.mutate_long_term_memory(control(MemoryLongTermMutation::Delete {
            target: MemoryLongTermTarget::RecordId(record.id.clone())
        }))
        .unwrap()
        .accepted
    );
    assert!(detail(&a, &record.id).tombstone.is_some());
    assert!(detail(&other, &record.id).tombstone.is_none());
}

#[test]
fn recreated_explicit_private_scope_cannot_reuse_the_preceding_partition() {
    let flash = Arc::new(Flash::default());
    let open = || handle(flash.clone(), Arc::new(Firmware::default())).unwrap();
    let store = open();
    let a = mounted(store.clone(), "a");
    let private = |rt: &MemoryRuntime| {
        MemorySubjectVisibilityPolicy::private_for(rt.subject_registry(), rt.scoped_runtime())
            .unwrap()
    };
    let first = private(&a);
    a.write(fact("initial", Some(first.clone()))).unwrap();
    let root = store
        .subject_authority_root(a.memory_space_id())
        .unwrap()
        .unwrap();
    let mut next = root.registry.clone();
    let prior = next.active_ref(a.subject_id()).unwrap();
    let mut old = next.subject(a.subject_id()).unwrap().clone();
    old.lifecycle_state = SubjectLifecycleState::Retired;
    next.upsert_subject(old).unwrap();
    let retired = store
        .compare_exchange_subject_registry(&root, next)
        .unwrap();
    let mut next = retired.registry.clone();
    next.recreate_subject(
        &prior,
        SubjectDescriptor::agent_persona(a.subject_id(), "renewed"),
    )
    .unwrap();
    store
        .compare_exchange_subject_registry(&retired, next)
        .unwrap();
    let b = mounted(open(), "a");
    assert!(list(&b).records.is_empty());
    assert!(b.write(fact("stale", Some(first))).is_err());
    b.write(fact("renewed", Some(private(&b)))).unwrap();
    let record = list(&b).records.remove(0).record;
    assert_eq!(record.content, "renewed");
    let change = control(MemoryLongTermMutation::ChangeScope {
        target: MemoryLongTermTarget::RecordId(record.id.clone()),
        source_scope: LongTermMemorySourceScope::Chat,
        subject_visibility: private(&b),
    });
    assert!(b.mutate_long_term_memory(change).unwrap().accepted);
    assert_eq!(
        list(&mounted(open(), "a")).records[0].record.content,
        "renewed"
    );
}
