use super::*;

fn exercise(count: usize, linked: usize, transition: TranscriptLifecycleTransition) {
    let root = std::env::temp_dir().join(format!(
        "bm-withdraw-{}-{count}-{linked}",
        std::process::id()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let config =
        StoreBackendConfig::sqlite(root.join("store.sqlite"), support::host_embedded_profile())
            .unwrap();
    let open = || {
        let store = support::open_memory_store(config.clone()).unwrap();
        let runtime = support::test_runtime_with_subject_registry(
            store.clone(),
            "agent-a",
            &default_agent_subject_id("agent-a"),
            "chat-source-a",
            SubjectRegistry::single_agent_default("owner-default", "agent-a").unwrap(),
        );
        (store, runtime)
    };
    let (store, runtime) = open();
    assert_eq!(
        runtime
            .runtime_budget()
            .governed_state_budget
            .max_validity_joins,
        64
    );
    let reference = commit_source(
        &runtime,
        &default_agent_subject_id("agent-a"),
        "chat-source-a",
    );
    let mut facts = (0..count)
        .map(|i| {
            let mut fact = draft(&format!("budget-{i}"));
            fact.content = format!("用户偏好编号{i}。");
            fact.supporting_citations = vec![format!("operator:accepted-{i}")];
            fact
        })
        .collect::<Vec<_>>();
    facts.sort_by_key(|f| f.stable_id().unwrap());
    for fact in facts.iter_mut().rev().take(linked) {
        fact.subject_visibility =
            MemorySubjectVisibilityPolicy::OnlySubjects(vec![runtime.subject_id().to_owned()]);
        fact.supporting_citations.push(reference.display_citation());
    }
    for chunk in facts.chunks(10) {
        let report = runtime
            .write(MemoryWriteRequest::LongTermExtraction {
                extraction: ParsedLongTermMemoryExtraction {
                    upserts: chunk.to_vec(),
                    deletes: Vec::new(),
                    skill_writes: Vec::new(),
                },
            })
            .unwrap();
        assert_eq!(report.changed, chunk.len());
    }
    let detail = |runtime: &MemoryRuntime, index: usize| {
        runtime
            .get_long_term_memory(MemoryLongTermDetailRequest {
                target: MemoryLongTermTarget::RecordId(facts[index].stable_id().unwrap()),
                view: MemoryLongTermControlView::Operator,
            })
            .unwrap()
            .record
            .unwrap()
    };
    let first = detail(&runtime, 0);
    assert_eq!(
        detail(&runtime, count - 1).transcript_sources.len(),
        usize::from(linked > 0)
    );
    let before = store.replay_harness().export_store_snapshot().unwrap();
    let result = runtime.request_transcript_lifecycle(MemoryTranscriptLifecycleRequest {
        memory_space_id: runtime.memory_space_id().into(),
        channel_id: "llm.gateway".into(),
        conversation_id: "identical-conversation".into(),
        turn_id: Some("identical-turn".into()),
        transition,
        reason: "withdrawal join accounting".into(),
    });
    if linked > 64 {
        assert_eq!(
            result.unwrap_err().stage(),
            "transcript_factual_source_budget"
        );
        assert_eq!(
            before,
            store.replay_harness().export_store_snapshot().unwrap()
        );
    } else {
        assert_eq!(result.unwrap().transcript.affected_turns, 1);
    }
    drop(runtime);
    drop(store);
    let (_store, runtime) = open();
    assert_eq!(first, detail(&runtime, 0));
    assert_eq!(
        detail(&runtime, count - 1).transcript_sources.len(),
        usize::from(linked > 64)
    );
    drop(runtime);
    drop(_store);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn withdrawal_counts_only_linked_facts() {
    exercise(65, 64, TranscriptLifecycleTransition::Mask);
    exercise(65, 0, TranscriptLifecycleTransition::DeleteRaw);
    exercise(66, 1, TranscriptLifecycleTransition::Mask);
}

#[test]
fn withdrawal_rejects_excess_links_atomically() {
    exercise(65, 65, TranscriptLifecycleTransition::DeleteRaw);
}
