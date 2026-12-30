use super::*;

#[test]
fn nv05_item_delete_raw_rejects_tool_result_with_active_learning_evidence() {
    let space = "space:nv05b";
    let subject = "subject:nv05b";
    let (platform, access) = open_bound_platform(space, subject);
    let now = 21_000u64;
    let rt_budget = platform.current_runtime_budget(now);
    let tx_budget = rt_budget.transcript_governance_budget.clone();
    let key = ConversationKey::new(space, "cli", "conv-nv05b").unwrap();

    let begin = begin_intent(
        &key,
        "turn-tool",
        vec![
            user_item("run shell tool", now),
            TranscriptItemInput::ToolCall {
                call_id: "call-1".to_string(),
                tool_name: "tool:test".to_string(),
                arguments_json: "{\"cmd\":\"echo ok\"}".to_string(),
                risk_level: None,
                observed_at: now + 1,
                reply_to_item_id: None,
                actor: None,
            },
            TranscriptItemInput::ToolResult {
                call_id: "call-1".to_string(),
                tool_name: "tool:test".to_string(),
                outcome: ToolResultOutcome::Succeeded,
                summary: "ok".to_string(),
                output: "ok".to_string(),
                exit_code: Some(0),
                duration_ms: Some(12),
                external_content: false,
                external_spill_hint: None,
                observed_at: now + 2,
                reply_to_item_id: None,
                actor: None,
            },
            assistant_item("done", now + 3),
        ],
        now,
    );
    platform
        .transcript_store()
        .begin_turn_with_scope(
            subject,
            &begin,
            &tx_budget,
            Some(Box::new(access.clone())),
            None,
        )
        .unwrap();
    platform
        .transcript_store()
        .finish_turn_with_chat_id(
            subject,
            &FinishTurnIntent {
                key: key.clone(),
                turn_id: "turn-tool".to_string(),
                terminal_status: TurnTerminalStatus::Completed,
                execution_observation: None,
                learning_input: None,
                selection_receipt_id: None,
                now_secs: now + 4,
            },
            &tx_budget,
            Some("chat-r2"),
            None,
        )
        .unwrap();

    let turn_key = TranscriptTurnHeader::storage_key_for(&key, subject, "turn-tool");
    let mut hdr: TranscriptTurnHeader = serde_json::from_value(
        platform
            .storage()
            .get_json(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &turn_key)
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    let obs = hdr.settled_summary.as_ref().unwrap().tool_observations[0].clone();
    let tool_item_id = obs.observation_id.clone();

    let mut ev = PostTurnLearningEvidenceV3 {
        method_learning_inputs: Vec::new(),
        method_adoptions: Vec::new(),
        method_task_evaluations: Vec::new(),
        submitted_input_commitment: Some(sha("commit-nv05b")),
        schema_version: POST_TURN_LEARNING_EVIDENCE_SCHEMA_VERSION,
        memory_space_id: space.to_string(),
        mounted_subject_id: subject.to_string(),
        conversation_id: "conv-nv05b".to_string(),
        turn_id: "turn-tool".to_string(),
        canonical_turn_digest: hdr.canonical_turn_digest.clone().unwrap(),
        tool_call_count: 1,
        selection_receipt: None,
        runtime_skill_feedback: Vec::new(),
        agent_skill_feedback: Vec::new(),
        task_learning_feedback: Vec::new(),
        agent_tool_feedback: vec![AdmittedAgentToolEvidenceV1 {
            registry_ref: AgentToolRegistryRef {
                registry_id: "registry:test".to_string(),
                fingerprint: "fp:test".to_string(),
                scope: AgentToolRegistryScope::Global,
            },
            tool_id: "tool:test".to_string(),
            schema_fingerprint: "schema:test".to_string(),
            execution_facts: vec![ToolExecutionFactV1 {
                observation_id: tool_item_id.clone(),
                call_id: "call-1".to_string(),
                outcome: ToolExecutionOutcome::Succeeded,
                source_sensitivity: ProceduralSourceSensitivity::NonPrivate,
                started_at: Some(now + 2),
                completed_at: Some(now + 2),
            }],
            method_evidence: Vec::new(),
            submitted_method_count: 0,
            rejected_methods: Vec::new(),
        }],
        authority: ProceduralFeedbackAuthorityV2::Empty,
        learning_evidence_digest: String::new(),
    };
    ev.learning_evidence_digest = ev.canonical_digest().unwrap();
    hdr.learning_evidence = Some(Box::new(ev));
    platform
        .storage()
        .commit(
            WriteBatch::new("seed-nv05b-ev").with_mutation(Mutation::PutJson {
                namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
                key: turn_key,
                value: serde_json::to_value(&hdr).unwrap(),
            }),
        )
        .unwrap();

    let hooks = SdkTranscriptLifecycleHooks::new(
        platform.storage().clone(),
        platform.event_scope().clone(),
        rt_budget,
    );
    let err = platform
        .transcript_store()
        .delete_raw_in_scope(
            subject,
            &key,
            &TranscriptLifecycleGranularity::Item {
                turn_id: "turn-tool".to_string(),
                item_id: tool_item_id.clone(),
            },
            now + 10,
            &tx_budget,
            Some(&access),
            &hooks,
        )
        .expect_err("item DeleteRaw on ToolResult covered by learning_evidence MUST fail");
    assert_eq!(err.stage(), "procedural_selection_authority");

    let items: Vec<TranscriptItemRecord> = platform
        .storage()
        .with_snapshot(|snap| {
            let prefix = TranscriptItemRecord::conversation_prefix(&key, subject);
            let rows = snap.list_json_prefix(CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE, &prefix)?;
            rows.into_iter()
                .map(|(_, v)| Ok(serde_json::from_value(v).unwrap()))
                .collect::<bm_core::Result<Vec<_>>>()
        })
        .unwrap();
    let tr = items.iter().find(|i| i.item_id == tool_item_id).unwrap();
    assert_eq!(tr.lifecycle_state, TranscriptLifecycleState::Active);
}

#[test]
fn nv06_open_turn_delete_raw_redacts_before_settle_and_meta_cas_and_obs_recompute() {
    let space = "space:nv06";
    let subject = "subject:nv06";
    let (platform, access) = open_bound_platform(space, subject);
    let now = 22_000u64;
    let tx_budget = platform
        .current_runtime_budget(now)
        .transcript_governance_budget;
    let key = ConversationKey::new(space, "cli", "conv-nv06").unwrap();

    // Part A (F-04): Open turn with unclosed ToolCall and aliased external_thread_id.
    platform
        .transcript_store()
        .create_conversation(
            subject,
            &CreateConversationIntent {
                key: key.clone(),
                title: Some("Alias Thread".to_string()),
                external_thread_id: Some("ext-chat-42".to_string()),
                now_secs: now,
            },
            Some(&access),
        )
        .unwrap();
    let begin_open = begin_intent(
        &key,
        "turn-open",
        vec![
            user_item("secret open message", now + 1),
            TranscriptItemInput::ToolCall {
                call_id: "unclosed-call".to_string(),
                tool_name: "fetch".to_string(),
                arguments_json: "{\"url\":\"https://example.invalid\"}".to_string(),
                risk_level: None,
                observed_at: now + 2,
                reply_to_item_id: None,
                actor: None,
            },
        ],
        now + 1,
    );
    platform
        .transcript_store()
        .begin_turn_with_scope(
            subject,
            &begin_open,
            &tx_budget,
            Some(Box::new(access.clone())),
            None,
        )
        .unwrap();

    let (rep, _, _, _) = platform
        .transcript_store()
        .apply_scoped_transcript_lifecycle(
            subject,
            &TranscriptLifecycleRequest {
                key: key.clone(),
                turn_id: Some("turn-open".to_string()),
                transition: TranscriptLifecycleTransition::DeleteRaw,
                reason: "purge_open".to_string(),
                requested_by: subject.to_string(),
                requested_at: now + 5,
            },
            &tx_budget,
            Some(&access),
            &NoopLifecycleHooks,
        )
        .expect("open turn DeleteRaw must succeed");
    assert_eq!(rep.affected_turns, 1);

    let turn_key = TranscriptTurnHeader::storage_key_for(&key, subject, "turn-open");
    let hdr: TranscriptTurnHeader = serde_json::from_value(
        platform
            .storage()
            .get_json(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &turn_key)
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        hdr.turn_phase,
        TurnPhase::Settled(TurnTerminalStatus::Cancelled)
    );
    assert_eq!(
        hdr.session_chat_id(),
        "ext-chat-42",
        "open-turn DeleteRaw MUST preserve ConversationMeta.external_thread_id"
    );
    let items: Vec<TranscriptItemRecord> = platform
        .storage()
        .with_snapshot(|snap| {
            let prefix = TranscriptItemRecord::conversation_prefix(&key, subject);
            let rows = snap.list_json_prefix(CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE, &prefix)?;
            rows.into_iter()
                .map(|(_, v)| Ok(serde_json::from_value(v).unwrap()))
                .collect::<bm_core::Result<Vec<_>>>()
        })
        .unwrap();
    assert_eq!(
        items.len(),
        2,
        "open-turn DeleteRaw MUST NOT create orphan synthetic ToolResult items"
    );
    assert!(!items
        .iter()
        .any(|i| matches!(i.payload, TranscriptItemPayload::ToolResult(_))));
    let recomputed = compute_canonical_turn_digest_v3(&hdr, &items).unwrap();
    assert_eq!(
        hdr.canonical_turn_digest.as_deref(),
        Some(recomputed.as_str())
    );
    platform
        .transcript_store()
        .verify_raw_deleted(subject, &key, "turn-open")
        .unwrap();

    // Part B (F-05): Mask recomputes `last_execution_observation_turn_id` & unconditional Meta CAS.
    let key2 = ConversationKey::new(space, "cli", "conv-nv06-obs").unwrap();
    for (idx, tid) in [(1u64, "turn-obs-1"), (2u64, "turn-obs-2")] {
        let ts = now + 20 + idx * 10;
        let b = begin_intent(
            &key2,
            tid,
            vec![user_item("work update", ts), assistant_item("done", ts + 1)],
            ts,
        );
        platform
            .transcript_store()
            .begin_turn_with_scope(
                subject,
                &b,
                &tx_budget,
                Some(Box::new(access.clone())),
                None,
            )
            .unwrap();
        platform
            .transcript_store()
            .finish_turn_with_chat_id(
                subject,
                &FinishTurnIntent {
                    key: key2.clone(),
                    turn_id: tid.to_string(),
                    terminal_status: TurnTerminalStatus::Completed,
                    execution_observation: Some(Box::new(TurnExecutionObservation {
                        key: key2.clone(),
                        mounted_subject_id: subject.to_string(),
                        relationship_id: None,
                        turn_id: tid.to_string(),
                        turn_seq: idx,
                        observed_at: ts + 2,
                        ledger: Box::new(TurnLedger {
                            req_id: format!("req-{idx}"),
                            reason: "deploy".to_string(),
                            user_preview: "work".to_string(),
                            reply_preview: "done".to_string(),
                            status: TurnLedgerStatus::Answered,
                            updated_at_ms: (ts + 2) * 1000,
                            ..TurnLedger::default()
                        }),
                    })),
                    learning_input: None,
                    selection_receipt_id: None,
                    now_secs: ts + 2,
                },
                &tx_budget,
                Some("chat-r2"),
                None,
            )
            .unwrap();
    }
    let meta_key2 = ConversationMeta::storage_key_for(&key2, subject);
    let meta_before: ConversationMeta = serde_json::from_value(
        platform
            .storage()
            .get_json(CONVERSATION_META_NAMESPACE, &meta_key2)
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        meta_before.last_execution_observation_turn_id.as_deref(),
        Some("turn-obs-2")
    );

    platform
        .transcript_store()
        .apply_scoped_transcript_lifecycle(
            subject,
            &TranscriptLifecycleRequest {
                key: key2.clone(),
                turn_id: Some("turn-obs-2".to_string()),
                transition: TranscriptLifecycleTransition::Mask,
                reason: "mask_obs_2".to_string(),
                requested_by: subject.to_string(),
                requested_at: now + 60,
            },
            &tx_budget,
            Some(&access),
            &NoopLifecycleHooks,
        )
        .unwrap();
    let meta_after_mask: ConversationMeta = serde_json::from_value(
        platform
            .storage()
            .get_json(CONVERSATION_META_NAMESPACE, &meta_key2)
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        meta_after_mask
            .last_execution_observation_turn_id
            .as_deref(),
        Some("turn-obs-1")
    );

    let archive_plan = platform
        .storage()
        .with_snapshot(|snap| {
            plan_transcript_lifecycle_in_snapshot(
                snap,
                subject,
                &TranscriptLifecycleRequest {
                    key: key2.clone(),
                    turn_id: Some("turn-obs-1".to_string()),
                    transition: TranscriptLifecycleTransition::Archive,
                    reason: "archive_check_cas".to_string(),
                    requested_by: subject.to_string(),
                    requested_at: now + 70,
                },
                &tx_budget,
                TranscriptLifecyclePlanOptions::default(),
                Some(&access),
            )
        })
        .unwrap()
        .owner_plan
        .expect("archive owner plan");
    assert!(archive_plan.preconditions.iter().any(|p| matches!(
        p,
        Precondition::JsonExact { namespace, key, .. }
            if namespace == CONVERSATION_META_NAMESPACE && key == &meta_key2
    )));
    let closure_findings = platform.verify_domain_closure().unwrap();
    assert!(
        closure_findings.is_empty(),
        "verify_domain_closure MUST be 100% clean after NV-06 open-turn DeleteRaw + Mask: {closure_findings:?}"
    );
}
