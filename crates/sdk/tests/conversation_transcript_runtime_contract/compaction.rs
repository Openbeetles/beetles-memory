use super::*;
use bm_sdk::MemoryMutationOperationIdentity;
use bm_sdk::{
    ConversationCompactionModel, MemoryBriefProjectionRequest, MemoryConversationCompactionRequest,
    MemoryMutationOperationKind, MemoryRuntime,
};

const MARKER: &str = "compaction-proof-marigold";

fn request(runtime: &MemoryRuntime, through: u64, id: &str) -> MemoryConversationCompactionRequest {
    MemoryConversationCompactionRequest {
        key: ConversationKey::new(runtime.memory_space_id(), "llm.gateway", "conversation-a")
            .unwrap(),
        through_sequence: through,
        operation: MemoryMutationOperationIdentity::new(
            id,
            runtime.memory_space_id(),
            runtime.subject_id(),
            &runtime.scoped_runtime().actor_subject_id,
            MemoryMutationOperationKind::ConversationCompaction,
        )
        .unwrap(),
        request_governance: true,
    }
}

fn projection() -> MemoryProjectionRequest {
    MemoryProjectionRequest {
        binding: bm_sdk::ProceduralProjectionBindingV1::Preview,
        temporal_operation: bm_sdk::MemoryRecallTemporalOperation::Current,
        structured_query_facets: vec![],
        user_query: "conversation".into(),
        system_max_len: 8192,
        recent_messages_limit: 10,
        pressure: PressureLevel::Normal,
        mode_input: Default::default(),
        tool_registry_refs: vec![],
    }
}

struct Summarize<'a> {
    calls: usize,
    callback: Option<Box<dyn FnOnce() + 'a>>,
}
impl ConversationCompactionModel for Summarize<'_> {
    fn summarize(&mut self, _: &str, dialogue: &str) -> bm_core::Result<String> {
        assert!(dialogue.contains("history user"));
        self.calls += 1;
        if let Some(callback) = self.callback.take() {
            callback();
        }
        Ok(MARKER.into())
    }
}

fn commit(runtime: &MemoryRuntime, index: usize) {
    runtime
        .commit_transcript(MemoryTranscriptCommitRequest {
            turn: indexed_transcript_turn(index),
            host_refs: vec![],
        })
        .unwrap();
}

#[test]
fn checkpoint_controls_real_provider_history_brief_replay_and_withdrawal() {
    let profile = support::host_test_profile();
    let runtime = test_runtime_with_scope_and_subject(
        empty_store_platform(profile),
        profile,
        "llm.gateway",
        "chat-a",
        "subject-default",
    );
    commit(&runtime, 1);
    commit(&runtime, 2);
    let operation = request(&runtime, 2, "prefix-first");
    let mut model = Summarize {
        calls: 0,
        callback: None,
    };
    let first = runtime
        .compact_conversation_with_model(operation.clone(), &mut model)
        .unwrap();
    assert_eq!(first.through_sequence, 2);
    assert!(first.governance_requested);
    let replay = runtime
        .compact_conversation_with_model(operation.clone(), &mut model)
        .unwrap();
    assert!(replay.replayed);
    assert_eq!(replay.receipt, first.receipt);
    assert_eq!(model.calls, 1);
    let output = runtime.project(projection()).unwrap();
    assert!(output
        .provider_payload()
        .system_memory_block()
        .contains(MARKER));
    assert!(output.provider_payload().recent_messages().is_empty());
    commit(&runtime, 3);
    let output = runtime.project(projection()).unwrap();
    assert_eq!(
        output
            .provider_payload()
            .recent_messages()
            .iter()
            .map(|message| message.content.as_str())
            .collect::<Vec<_>>(),
        ["history user message 3", "history assistant message 3"]
    );
    let brief = runtime
        .project_brief(MemoryBriefProjectionRequest {
            binding: bm_sdk::ProceduralProjectionBindingV1::Preview,
            temporal_operation: bm_sdk::MemoryRecallTemporalOperation::Current,
            structured_query_facets: vec![],
            user_query: "conversation".into(),
            system_max_len: 8192,
            max_episodic_pulses: 2,
            max_factual_items: 1,
            include_procedural_hints: false,
            pressure: PressureLevel::Normal,
            mode_input: Default::default(),
            tool_registry_refs: vec![],
        })
        .unwrap();
    assert!(brief.provider_payload().recent_messages().is_empty());
    assert!(brief
        .provider_payload()
        .system_memory_block()
        .contains(MARKER));
    let ui = runtime
        .replay_transcript(MemoryTranscriptReplayRequest {
            memory_space_id: runtime.memory_space_id().into(),
            channel_id: "llm.gateway".into(),
            conversation_id: "conversation-a".into(),
            limit: 8,
            cursor: None,
            view: TranscriptReplayView::HostUi,
        })
        .unwrap();
    assert_eq!(ui.slice.turns.len(), 3);
    let scope =
        MemoryArchiveScope::subject(runtime.memory_space_id(), runtime.subject_id()).unwrap();
    let archive = runtime
        .export_memory_space(MemorySpaceExportRequest {
            scope: scope.clone(),
            private_material_policy: MemorySpacePrivateMaterialPolicy::IncludePrivate,
        })
        .unwrap()
        .archive;
    assert!(!archive.contains_json_namespace("conversation_compaction_checkpoint"));
    assert!(!archive.contains_json_namespace("conversation_compaction_governance_source"));
    runtime
        .request_transcript_lifecycle(MemoryTranscriptLifecycleRequest {
            memory_space_id: runtime.memory_space_id().into(),
            channel_id: "llm.gateway".into(),
            conversation_id: "conversation-a".into(),
            turn_id: Some("history-turn-001".into()),
            transition: TranscriptLifecycleTransition::DeleteRaw,
            reason: "withdraw".into(),
        })
        .unwrap();
    assert!(runtime
        .import_memory_space(MemorySpaceImportRequest {
            scope,
            expected_private_material_policy: MemorySpacePrivateMaterialPolicy::IncludePrivate,
            archive
        })
        .is_err());
    let after = runtime.project(projection()).unwrap();
    assert!(!after
        .provider_payload()
        .system_memory_block()
        .contains(MARKER));
    let retry = runtime.compact_conversation(operation).unwrap();
    assert!(retry.replayed);
    assert!(!retry.governance_requested);
    assert_eq!(retry.receipt, first.receipt);
}

fn lifecycle(runtime: &MemoryRuntime, index: usize, transition: TranscriptLifecycleTransition) {
    runtime
        .request_transcript_lifecycle(MemoryTranscriptLifecycleRequest {
            memory_space_id: runtime.memory_space_id().into(),
            channel_id: "llm.gateway".into(),
            conversation_id: "conversation-a".into(),
            turn_id: Some(format!("history-turn-{index:03}")),
            transition,
            reason: "withdraw source authority".into(),
        })
        .unwrap();
}

#[test]
fn model_can_append_a_suffix_but_withdrawal_during_generation_rejects_the_entire_commit() {
    let profile = support::host_test_profile();
    let store = empty_store_platform(profile);
    let runtime = test_runtime_with_scope_and_subject(
        store.clone(),
        profile,
        "llm.gateway",
        "chat-a",
        "subject-default",
    );
    commit(&runtime, 1);
    let first = request(&runtime, 1, "append-during-generation");
    let mut model = Summarize {
        calls: 0,
        callback: Some(Box::new(|| commit(&runtime, 2))),
    };
    let committed = runtime
        .compact_conversation_with_model(first, &mut model)
        .unwrap();
    assert_eq!(model.calls, 1);
    assert!(!committed.replayed);
    assert_eq!(
        runtime
            .project(projection())
            .unwrap()
            .provider_payload()
            .recent_messages()
            .len(),
        2
    );
    let second = request(&runtime, 2, "withdraw-during-generation");
    let mut model = Summarize {
        calls: 0,
        callback: Some(Box::new(|| {
            lifecycle(&runtime, 1, TranscriptLifecycleTransition::Mask)
        })),
    };
    let error = runtime
        .compact_conversation_with_model(second.clone(), &mut model)
        .unwrap_err();
    assert_eq!(error.stage(), "conversation_compaction");
    assert_eq!(model.calls, 1);
    let stored = store.export_replay_snapshot().unwrap();
    let op_key = second.operation.storage_key();
    assert!(!stored
        .json
        .contains_key("conversation_compaction_checkpoint"));
    assert!(!stored.json.values().any(|docs| docs.contains_key(&op_key)));
    let report = runtime.compact_conversation(second).unwrap();
    assert!(!report.replayed);
    assert!(!runtime
        .project(projection())
        .unwrap()
        .provider_payload()
        .system_memory_block()
        .contains(MARKER));
}

#[test]
fn unproven_external_turn_never_reaches_the_model_or_governance_and_history_excludes_future_checkpoint(
) {
    let profile = support::host_test_profile();
    let store = empty_store_platform(profile);
    let runtime = test_runtime_with_scope_and_subject(
        store.clone(),
        profile,
        "llm.gateway",
        "chat-a",
        "subject-default",
    );
    let mut external = indexed_transcript_turn(1);
    external.external_content_used = true;
    runtime
        .commit_transcript(MemoryTranscriptCommitRequest {
            turn: external,
            host_refs: vec![],
        })
        .unwrap();
    let mut model = Summarize {
        calls: 0,
        callback: None,
    };
    let report = runtime
        .compact_conversation_with_model(request(&runtime, 1, "unknown-external"), &mut model)
        .unwrap();
    assert_eq!(model.calls, 0);
    assert!(!report.governance_requested);
    commit(&runtime, 2);
    let mut request = request(&runtime, 2, "known-dialogue");
    request.request_governance = false;
    runtime
        .compact_conversation_with_model(request, &mut model)
        .unwrap();
    assert_eq!(model.calls, 1);
    let mut historic = projection();
    historic.temporal_operation = bm_sdk::MemoryRecallTemporalOperation::HistoricalAsOf {
        as_of_time: 1_799_999_999,
    };
    let earlier = runtime.project(historic).unwrap();
    assert!(!earlier
        .provider_payload()
        .system_memory_block()
        .contains(MARKER));
    assert!(earlier.provider_payload().recent_messages().is_empty());
    let current = runtime.project(projection()).unwrap();
    assert_eq!(
        current
            .provider_payload()
            .system_memory_block()
            .matches(MARKER)
            .count(),
        1
    );
    assert!(!format!("{:?}", current.report().gateway_audit()).contains(MARKER));
}

#[cfg(feature = "sqlite-store")]
#[test]
fn sqlite_300_turn_prefix_survives_reopen_301_is_the_only_raw_suffix_and_deletion_erases_checkpoint_bytes(
) {
    use std::time::{SystemTime, UNIX_EPOCH};
    let root = std::env::temp_dir().join(format!(
        "bm-compaction-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&root).unwrap();
    struct OwnedDirectory(std::path::PathBuf);
    impl Drop for OwnedDirectory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = OwnedDirectory(root.clone());
    let profile = support::host_test_profile();
    let config = bm_sdk::StoreBackendConfig::sqlite(root.join("memory.sqlite3"), profile).unwrap();
    let open = || {
        test_runtime_with_scope_and_subject(
            support::open_memory_store(config.clone()).unwrap(),
            profile,
            "llm.gateway",
            "chat-a",
            "subject-default",
        )
    };
    let runtime = open();
    for seq in 1..=300 {
        if seq % 16 == 1 {
            runtime.refresh_runtime_resource_snapshot().unwrap();
        }
        commit(&runtime, seq);
    }
    let mut req = request(&runtime, 300, "300 turns");
    req.request_governance = false;
    let mut model = Summarize {
        calls: 0,
        callback: None,
    };
    let first = runtime
        .compact_conversation_with_model(req.clone(), &mut model)
        .unwrap();
    assert!(model.calls > 1);
    drop(runtime);
    let runtime = open();
    assert_eq!(
        runtime.compact_conversation(req).unwrap().receipt,
        first.receipt
    );
    let output = runtime.project(projection()).unwrap();
    assert_eq!(
        output
            .provider_payload()
            .system_memory_block()
            .matches(MARKER)
            .count(),
        1
    );
    assert!(output.provider_payload().recent_messages().is_empty());
    commit(&runtime, 301);
    let output = runtime.project(projection()).unwrap();
    assert_eq!(
        output
            .provider_payload()
            .recent_messages()
            .iter()
            .map(|m| m.content.as_str())
            .collect::<Vec<_>>(),
        ["history user message 301", "history assistant message 301"]
    );
    lifecycle(&runtime, 299, TranscriptLifecycleTransition::DeleteRaw);
    drop(runtime);
    let runtime = open();
    assert!(!runtime
        .project(projection())
        .unwrap()
        .provider_payload()
        .system_memory_block()
        .contains(MARKER));
    let db = rusqlite::Connection::open_with_flags(
        root.join("memory.sqlite3"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let count: i64 = db
        .query_row(
            "SELECT count(*) FROM bm_kv WHERE namespace='conversation_compaction_checkpoint'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(count, 0);
}
