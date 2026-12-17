use super::{learn, learn_as, marker, mount, mount_as, observe, support, AGENTS, WRITE_CHAT};
use bm_sdk::{
    LongTermMemoryDraft, LongTermMemoryEntry, LongTermMemoryProvenance, LongTermMemoryQuery,
    MemoryEvidenceAuthority, MemoryLongTermControlView, MemoryLongTermListRequest,
    MemoryLongTermMutation, MemoryLongTermMutationRequest, MemoryLongTermTarget, MemoryRuntime,
    RuntimeLifecycleModeInput,
};

fn one_fact(runtime: &MemoryRuntime) -> LongTermMemoryEntry {
    let mut listed = runtime
        .list_long_term_memory(MemoryLongTermListRequest {
            query: LongTermMemoryQuery::default(),
            cursor: None,
            limit: 10,
            view: MemoryLongTermControlView::HostUi,
        })
        .expect("list authorized facts")
        .records;
    assert_eq!(listed.len(), 1);
    listed.pop().unwrap().record
}

fn assert_independent(first: &MemoryRuntime, second: &MemoryRuntime, names: [&str; 2]) {
    assert_eq!(observe(first, names), ([true, false], 1, 1));
    assert_eq!(observe(second, names), ([false, true], 1, 1));
    let a = one_fact(first);
    let b = one_fact(second);
    assert_eq!(a.kind, b.kind);
    assert_eq!(a.topic, b.topic);
    assert_ne!(a.id, b.id);
    assert!(a.content.contains(names[0]));
    assert!(b.content.contains(names[1]));
}

#[test]
fn same_topic_and_turn_id_are_independent_across_agents() {
    let store = support::empty_store_platform(support::host_test_profile());
    let (a, b) = (marker(), marker());
    learn(&store, &a);
    learn_as(&mount(&store, AGENTS[1], "chat-b"), &b);
    assert_independent(
        &mount(&store, AGENTS[0], "read-a"),
        &mount(&store, AGENTS[1], "read-b"),
        [&a, &b],
    );
    assert_eq!(
        observe(&mount(&store, AGENTS[2], "read-c"), [&a, &b]),
        ([false; 2], 0, 0)
    );
}

#[test]
fn same_agent_keeps_different_human_actors_separate() {
    let store = support::empty_store_platform(support::host_test_profile());
    let (first, second) = (marker(), marker());
    learn(&store, &first);
    let other = |chat| mount_as(&store, AGENTS[0], chat, "second-user");
    assert_eq!(observe(&other("other-before"), [&first]), ([false], 0, 0));
    let writer = other("other-write");
    let mut request = super::turn(&writer, &second);
    request.turn.conversation.conversation_id = Some("window-second".into());
    request.turn.source.client_conversation_hint = Some("window-second".into());
    super::learn_turn(&writer, &second, request);
    assert_independent(
        &mount(&store, AGENTS[0], "read-a"),
        &other("other-read"),
        [&first, &second],
    );
}

fn correction(record: &LongTermMemoryEntry) -> MemoryLongTermMutation {
    MemoryLongTermMutation::Correct {
        target: MemoryLongTermTarget::RecordId(record.id.clone()),
        replacement: LongTermMemoryDraft {
            kind: record.kind.clone(),
            topic: record.topic.clone(),
            content: format!("The user asked to be called {}.", marker()),
            keywords: vec!["preferred name".into()],
            privacy: record.privacy,
            source_chat_id: record.source_chat_id.clone(),
            source_type: Some(record.source_type),
            source_scope: Some(record.source_scope),
            subject_visibility: record.subject_visibility.clone(),
            provenance: LongTermMemoryProvenance::new(MemoryEvidenceAuthority::UserAsserted),
            confidence: Some(record.confidence),
            freshness: Some(record.freshness),
            stale_hint: Some(record.stale_hint),
            supporting_citations: vec!["operator:explicit-correction".into()],
            canonical_entities: vec![],
            evidence_count: Some(1),
            observed_at: Some(record.observed_at + 1),
            source_revision: record.source_revision.map(|rev| rev + 1),
            governed_evidence_refs: vec![],
        },
    }
}

fn assert_owner_only(operation: impl FnOnce(&LongTermMemoryEntry) -> MemoryLongTermMutation) {
    let store = support::empty_store_platform(support::host_test_profile());
    let name = marker();
    learn(&store, &name);
    let a = mount(&store, AGENTS[0], WRITE_CHAT);
    let b = mount(&store, AGENTS[1], "chat-b");
    let original = one_fact(&a);
    let request = MemoryLongTermMutationRequest {
        operation: operation(&original),
        reason: "Explicitly requested profile change".into(),
        dry_run: false,
        mode_input: RuntimeLifecycleModeInput::default(),
    };
    // B knows the exact ID. The same human actor and a valid command do not authorize B.
    let report = b
        .mutate_long_term_memory(request.clone())
        .expect("foreign ID must resolve as absent");
    assert_eq!(report.target_report.not_found_count, 1);
    assert_eq!(report.target_report.resolved_count, 0);
    assert!(!report.accepted);
    assert!(report.target_report.resolved_record_ids.is_empty());
    assert!(report.affected_records.is_empty());
    assert!(report.tombstones.is_empty());
    assert_eq!(one_fact(&a), original);
    assert!(
        a.mutate_long_term_memory(request)
            .expect("authorized mutation")
            .accepted
    );
}

#[test]
fn another_agent_cannot_correct_a_private_fact_by_id() {
    assert_owner_only(correction);
}

#[test]
fn another_agent_cannot_delete_a_private_fact_by_id() {
    assert_owner_only(|record| MemoryLongTermMutation::Delete {
        target: MemoryLongTermTarget::RecordId(record.id.clone()),
    });
}

#[test]
fn a_different_actor_cannot_reuse_an_existing_transcript_key() {
    let store = support::empty_store_platform(support::host_test_profile());
    let (first, second) = (marker(), marker());
    learn(&store, &first);
    let owner = mount(&store, AGENTS[0], WRITE_CHAT);
    let original = one_fact(&owner);
    let other = mount_as(&store, AGENTS[0], WRITE_CHAT, "second-user");
    let error = other
        .finalize_turn(super::turn(&other, &second))
        .err()
        .expect("conflicting replay");
    let bm_sdk::Error::Other { source, .. } = error else {
        panic!("expected typed evidence conflict")
    };
    assert_eq!(
        source
            .downcast_ref::<bm_sdk::ProceduralLearningSdkError>()
            .unwrap()
            .key,
        bm_sdk::ProceduralLearningErrorKeyV1::EvidenceConflict
    );
    assert_eq!(observe(&other, [&first, &second]), ([false; 2], 0, 0));
    assert_eq!(one_fact(&owner), original);
    assert_eq!(observe(&owner, [&first, &second]), ([true, false], 1, 1));
}

#[test]
fn change_scope_cannot_publish_private_learning_to_everyone() {
    let store = support::empty_store_platform(support::host_test_profile());
    let name = marker();
    learn(&store, &name);
    let owner = mount(&store, AGENTS[0], WRITE_CHAT);
    let original = one_fact(&owner);
    let result = owner.mutate_long_term_memory(MemoryLongTermMutationRequest {
        operation: MemoryLongTermMutation::ChangeScope {
            target: MemoryLongTermTarget::RecordId(original.id.clone()),
            source_scope: original.source_scope,
            subject_visibility: bm_sdk::MemorySubjectVisibilityPolicy::AllSubjects,
        },
        reason: "Attempt to bypass sharing approval".into(),
        dry_run: false,
        mode_input: RuntimeLifecycleModeInput::default(),
    });
    if let Ok(report) = result {
        assert!(!report.accepted);
        assert!(report.affected_records.is_empty());
    }
    assert_eq!(one_fact(&owner), original);
    super::assert_visibility(&store, &name, [true, false, false]);
}

#[test]
fn another_actor_cannot_submit_a_private_extraction_delete() {
    let store = support::empty_store_platform(support::host_test_profile());
    let name = marker();
    learn(&store, &name);
    let owner = mount(&store, AGENTS[0], WRITE_CHAT);
    let original = one_fact(&owner);
    let other = mount_as(&store, AGENTS[0], "other", "second-user");
    let scope = original
        .subject_visibility
        .private_scope()
        .expect("private fact")
        .clone();
    let request = bm_sdk::MemoryWriteRequest::LongTermExtraction {
        extraction: bm_sdk::ParsedLongTermMemoryExtraction {
            upserts: vec![],
            deletes: vec![bm_sdk::LongTermMemorySlot {
                scope: Some(Box::new(scope)),
                kind: original.kind.clone(),
                topic: original.topic.clone(),
            }],
            skill_writes: vec![],
        },
    };
    if let Ok(report) = other.write(request.clone()) {
        assert_eq!(report.changed, 0);
    }
    assert_eq!(one_fact(&owner), original);
    assert_eq!(observe(&other, [&name]), ([false], 0, 0));
    assert_eq!(
        owner
            .write(request)
            .expect("authorized extraction delete")
            .changed,
        1
    );
}

#[test]
fn same_mount_replay_and_export_require_the_original_actor() {
    let store = support::empty_store_platform(support::host_test_profile());
    let name = marker();
    learn(&store, &name);
    let owner = mount(&store, AGENTS[0], WRITE_CHAT);
    let other = mount_as(&store, AGENTS[0], WRITE_CHAT, "second-user");
    for (runtime, expected) in [(&owner, 1), (&other, 0)] {
        let replay = runtime
            .replay_transcript(bm_sdk::MemoryTranscriptReplayRequest {
                memory_space_id: runtime.memory_space_id().to_string(),
                channel_id: "llm.gateway".into(),
                conversation_id: "window-a".into(),
                limit: 8,
                cursor: None,
                view: bm_sdk::TranscriptReplayView::HostUi,
            })
            .unwrap();
        assert_eq!(replay.slice.turns.len(), expected);
        let export = runtime
            .export_transcript(bm_sdk::MemoryTranscriptExportRequest {
                memory_space_id: runtime.memory_space_id().to_string(),
                channel_id: "llm.gateway".into(),
                conversation_id: "window-a".into(),
                limit: 8,
                cursor: None,
            })
            .unwrap();
        assert_eq!(export.slice.turns.len(), expected);
    }
}

#[test]
fn raw_withdrawal_cannot_be_requested_by_a_different_actor() {
    let store = support::empty_store_platform(support::host_test_profile());
    let name = marker();
    learn(&store, &name);
    let owner = mount(&store, AGENTS[0], WRITE_CHAT);
    let other = mount_as(&store, AGENTS[0], WRITE_CHAT, "second-user");
    let mask = |runtime: &MemoryRuntime| {
        runtime.request_transcript_lifecycle(bm_sdk::MemoryTranscriptLifecycleRequest {
            memory_space_id: runtime.memory_space_id().to_string(),
            channel_id: "llm.gateway".into(),
            conversation_id: "window-a".into(),
            turn_id: Some("turn-name".into()),
            transition: bm_sdk::TranscriptLifecycleTransition::Mask,
            reason: "withdraw private source".into(),
        })
    };
    assert!(mask(&other).is_err());
    assert_eq!(observe(&owner, [&name]), ([true], 1, 1));
    mask(&owner).unwrap();
    assert_eq!(observe(&owner, [&name]), ([false], 0, 0));
}

#[test]
fn same_owner_can_update_a_learned_preference_from_a_new_chat() {
    let store = support::empty_store_platform(support::host_test_profile());
    let (first, second) = (marker(), marker());
    learn(&store, &first);
    let reader = mount(&store, AGENTS[0], "audit");
    let previous = one_fact(&reader);
    let runtime = mount(&store, AGENTS[0], "second-chat");
    let mut next = super::turn(&runtime, &second);
    next.turn.turn_id = "updated-name".into();
    next.turn.conversation.conversation_id = Some("second-window".into());
    next.turn.source.client_conversation_hint = Some("second-window".into());
    super::learn_turn(&runtime, &second, next);
    let updated = one_fact(&reader);
    assert_eq!(updated.id, previous.id);
    assert!(updated.owner_revision > previous.owner_revision);
    assert!(updated.content.contains(&second));
    assert!(!updated.content.contains(&first));
    super::assert_visibility(&store, &second, [true, false, false]);
}

#[test]
fn withdrawn_private_learning_cannot_render_the_original_fact() {
    use bm_sdk::TranscriptLifecycleTransition;
    for transition in [
        TranscriptLifecycleTransition::Mask,
        TranscriptLifecycleTransition::DeleteRaw,
    ] {
        let store = support::empty_store_platform(support::host_test_profile());
        let name = marker();
        let runtime = mount(&store, AGENTS[0], WRITE_CHAT);
        learn_as(&runtime, &name);
        super::assert_visibility(&store, &name, [true, false, false]);
        withdraw_private_source(&runtime, transition);
        assert_private_source_absent(&store, &name);
    }
}

pub(super) fn withdraw_private_source(
    runtime: &MemoryRuntime,
    transition: bm_sdk::TranscriptLifecycleTransition,
) {
    runtime
        .request_transcript_lifecycle(bm_sdk::MemoryTranscriptLifecycleRequest {
            memory_space_id: runtime.memory_space_id().into(),
            channel_id: "llm.gateway".into(),
            conversation_id: "window-a".into(),
            turn_id: Some("turn-name".into()),
            transition,
            reason: "withdraw private source".into(),
        })
        .unwrap();
}

pub(super) fn assert_private_source_absent(store: &bm_sdk::MemoryStoreHandle, name: &str) {
    let runtime = mount(store, AGENTS[0], WRITE_CHAT);
    super::assert_visibility(store, name, [false; 3]);

    let list = runtime
        .list_long_term_memory(bm_sdk::MemoryLongTermListRequest {
            query: bm_sdk::LongTermMemoryQuery::default(),
            cursor: None,
            limit: 10,
            view: bm_sdk::MemoryLongTermControlView::HostUi,
        })
        .unwrap();
    assert!(list.records.is_empty(), "{list:?}");
}

#[test]
fn private_fact_binds_exact_turn_version_and_rejects_partial_support() {
    let store = support::empty_store_platform(support::host_test_profile());
    learn(&store, &marker());
    let mut fact = one_fact(&mount(&store, AGENTS[0], WRITE_CHAT));
    let mut header: bm_core::memory::TranscriptTurnHeader = serde_json::from_value(
        store
            .export_replay_snapshot()
            .unwrap()
            .json_docs
            .into_iter()
            .find(|doc| doc.namespace == "conversation_transcript_turn")
            .unwrap()
            .value,
    )
    .unwrap();
    let scope = fact.subject_visibility.private_scope();
    let source = &fact.transcript_sources[0];
    assert!(source.is_available_for_fact_header(&header, scope));
    let mut unbound = source.clone();
    unbound.canonical_turn_digest = None;
    assert!(!unbound.is_available_for_fact_header(&header, scope));
    let old = header.canonical_turn_digest.clone();
    header.canonical_turn_digest = Some(format!("sha256:{}", "0".repeat(64)));
    assert!(!source.is_available_for_fact_header(&header, scope));
    header.canonical_turn_digest = old;
    header.source_scope = None;
    assert!(!source.is_available_for_fact_header(&header, scope));
    let mut second = source.clone();
    second.turn_id = "different".into();
    fact.supporting_citations.push(second.display_citation());
    fact.transcript_sources.push(second);
    let projected = fact.project_transcript_evidence(|source| source.turn_id != "different");
    assert!(projected.content.is_empty());
    assert!(projected.topic.is_empty());
    assert!(projected.keywords.is_empty());
    assert!(projected.canonical_entities.is_empty());
    assert!(projected.supporting_citations.is_empty());
}

#[test]
fn private_transcript_citation_is_not_a_manual_publication_grant() {
    let store = support::empty_store_platform(support::host_test_profile());
    let a = mount(&store, AGENTS[0], WRITE_CHAT);
    let text = marker();
    learn_as(&a, &text);
    let record = one_fact(&a);
    let MemoryLongTermMutation::Correct {
        mut replacement, ..
    } = correction(&record)
    else {
        unreachable!()
    };
    replacement.topic = "manual-bypass".into();
    replacement.supporting_citations = vec![format!(
        "transcript:{}/llm.gateway/window-a#turn=turn-name",
        a.memory_space_id()
    )];
    replacement.content = format!("The user asked to be called {text}.");
    for policy in [
        bm_sdk::MemorySubjectVisibilityPolicy::AllSubjects,
        bm_sdk::MemorySubjectVisibilityPolicy::OnlySubjects(vec![a.subject_id().into()]),
    ] {
        replacement.subject_visibility = policy;
        let request = bm_sdk::MemoryWriteRequest::LongTermExtraction {
            extraction: bm_sdk::ParsedLongTermMemoryExtraction {
                upserts: vec![replacement.clone()],
                deletes: vec![],
                skill_writes: vec![],
            },
        };
        let error = a.write(request).unwrap_err();
        assert!(
            format!("{error:?}").contains("transcript_audience_expansion"),
            "{error:?}"
        );
    }
    // The same citation remains usable for an exact, authorized private write.
    replacement.subject_visibility = record.subject_visibility.clone();
    let same_owner_elsewhere = mount(&store, AGENTS[0], "second-chat");
    let report = same_owner_elsewhere
        .write(bm_sdk::MemoryWriteRequest::LongTermExtraction {
            extraction: bm_sdk::ParsedLongTermMemoryExtraction {
                upserts: vec![replacement],
                deletes: vec![],
                skill_writes: vec![],
            },
        })
        .unwrap();
    assert_eq!(report.changed, 1);
    let list = |runtime: &MemoryRuntime| {
        runtime
            .list_long_term_memory(MemoryLongTermListRequest {
                query: LongTermMemoryQuery::default(),
                cursor: None,
                limit: 10,
                view: MemoryLongTermControlView::HostUi,
            })
            .unwrap()
            .records
            .len()
    };
    assert_eq!(list(&a), 2);
    assert_eq!(
        list(&mount_as(&store, AGENTS[0], "another", "second-user")),
        0
    );
    assert_eq!(list(&mount(&store, AGENTS[1], "another")), 0);
    withdraw_private_source(&a, bm_sdk::TranscriptLifecycleTransition::DeleteRaw);
    assert_private_source_absent(&store, &text);
}
