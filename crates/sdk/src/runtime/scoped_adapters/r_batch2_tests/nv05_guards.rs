use super::*;

#[test]
fn nv05_item_delete_raw_cancels_in_flight_jobs_and_rejects_manifest_and_candidate_method() {
    use crate::runtime::procedural_store::{
        AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE, AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
        PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE,
        PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE,
    };
    use bm_core::memory::{
        ExternalContentCategoryV1, ExternalContentCompletenessV1, PostTurnGovernanceJobRefV2,
        PostTurnGovernanceScopeIndexV4, ProceduralAppliedOwnerBindingV1,
        ProceduralFeedbackApplicationLedgerV3, ProceduralFeedbackJobRefV2,
        ProceduralFeedbackJobStatusV1, ProceduralFeedbackScopeIndexV2,
        TranscriptExternalContentManifestV1, TranscriptExternalContentUseV1,
        POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE,
    };
    use bm_core::skills::{
        canonical_agent_tool_method_content_digest, AgentToolExperienceBodyV1,
        AgentToolExperienceOwnerHeadV3, AgentToolExperienceOwningScopeV1,
        AgentToolExperienceRetainedRevisionDigestV3, AgentToolExperienceRevisionMaterialV4,
        AgentToolExperienceStatus, AgentToolMethodSourceRefV2,
    };

    let space = "space:nv05c";
    let subject = "subject:nv05c";
    let (platform, access) = open_bound_platform(space, subject);
    let now = 23_000u64;
    let rt_budget = platform.current_runtime_budget(now);
    let tx_budget = rt_budget.transcript_governance_budget.clone();
    let hooks = SdkTranscriptLifecycleHooks::new(
        platform.storage().clone(),
        platform.event_scope().clone(),
        rt_budget.clone(),
    );
    let key = ConversationKey::new(space, "cli", "conv-nv05c").unwrap();

    // Case 1 (Finding #2): ToolResult covered by external_content_manifest (no learning_evidence) MUST fail closed.
    let begin1 = begin_intent(
        &key,
        "turn-ext-1",
        vec![
            user_item("inspect url", now),
            TranscriptItemInput::ToolResult {
                call_id: "call-ext".to_string(),
                tool_name: "web_fetch".to_string(),
                outcome: ToolResultOutcome::Succeeded,
                summary: "fetched".to_string(),
                output: "external payload".to_string(),
                exit_code: Some(0),
                duration_ms: None,
                external_content: true,
                external_spill_hint: None,
                observed_at: now + 1,
                reply_to_item_id: None,
                actor: None,
            },
            assistant_item("done", now + 2),
        ],
        now,
    );
    let b1 = platform
        .transcript_store()
        .begin_turn_with_scope(
            subject,
            &begin1,
            &tx_budget,
            Some(Box::new(access.clone())),
            None,
        )
        .unwrap();
    let ext_tool_id = b1.0.items[1].item_id.clone();
    platform
        .transcript_store()
        .finish_turn_with_chat_id(
            subject,
            &FinishTurnIntent {
                key: key.clone(),
                turn_id: "turn-ext-1".to_string(),
                terminal_status: TurnTerminalStatus::Completed,
                execution_observation: None,
                learning_input: None,
                selection_receipt_id: None,
                now_secs: now + 3,
            },
            &tx_budget,
            None,
            None,
        )
        .unwrap();
    let t1_key = TranscriptTurnHeader::storage_key_for(&key, subject, "turn-ext-1");
    let mut hdr1: TranscriptTurnHeader = serde_json::from_value(
        platform
            .storage()
            .get_json(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &t1_key)
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    hdr1.external_content_manifest = Some(TranscriptExternalContentManifestV1 {
        completeness: ExternalContentCompletenessV1::HostAttestedComplete,
        request_sha256: vec![sha("req-ext-1")],
        uses: vec![TranscriptExternalContentUseV1::Other {
            category: ExternalContentCategoryV1::ToolObservation,
            content_digest: sha("ext-payload"),
            request_sha256: sha("req-ext-1"),
            tool_observation_id: Some(ext_tool_id.clone()),
        }],
    });
    platform
        .storage()
        .commit(
            WriteBatch::new("seed-ext-manifest")
                .with_privilege(WritePrivilege::Retirement)
                .with_mutation(Mutation::PutJson {
                    namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
                    key: t1_key.clone(),
                    value: serde_json::to_value(&hdr1).unwrap(),
                }),
        )
        .unwrap();
    let ext_err = platform
        .transcript_store()
        .delete_raw_in_scope(
            subject,
            &key,
            &TranscriptLifecycleGranularity::Item {
                turn_id: "turn-ext-1".to_string(),
                item_id: ext_tool_id,
            },
            now + 5,
            &tx_budget,
            Some(&access),
            &hooks,
        )
        .expect_err(
            "single-item DeleteRaw on external_content_manifest-covered ToolResult MUST fail",
        );
    assert_eq!(ext_err.stage(), "transcript_external_content");

    // Case 2 (Finding #5): Active Pending PostTurnGovernanceJob + Pending ProceduralFeedbackJobV2
    // on a cleanly committed turn MUST be atomically cancelled in the same WriteBatch on single-item DeleteRaw.
    let key2 = ConversationKey::new(space, "cli", "conv-nv05c-jobs").unwrap();
    let delta2 = CanonicalTurnDelta {
        turn_id: "turn-jobs-1".to_string(),
        conversation: ConversationScope {
            channel: "cli".to_string(),
            chat_id: "conv-nv05c-jobs".to_string(),
            conversation_id: Some("conv-nv05c-jobs".to_string()),
        },
        subject: subject.to_string(),
        delivery_status: MemoryTurnDeliveryStatus::Delivered,
        source: test_source(),
        actor: None,
        input_messages: vec![
            TranscriptInputMessage::user("cancel my jobs").with_observed_at(now + 10)
        ],
        assistant_messages: vec![TranscriptAssistantMessage::complete(
            TranscriptInputMessage::assistant("reply").with_observed_at(now + 11),
        )],
        tool_observations: Vec::new(),
        external_content_used: false,
        candidate_ids: Vec::new(),
    };
    let mut ev1 = PostTurnLearningEvidenceV3 {
        method_learning_inputs: Vec::new(),
        method_adoptions: Vec::new(),
        method_task_evaluations: Vec::new(),
        submitted_input_commitment: None,
        schema_version: POST_TURN_LEARNING_EVIDENCE_SCHEMA_VERSION,
        memory_space_id: space.to_string(),
        mounted_subject_id: subject.to_string(),
        conversation_id: "conv-nv05c-jobs".to_string(),
        turn_id: "turn-jobs-1".to_string(),
        canonical_turn_digest: canonical_turn_learning_digest(&delta2).unwrap(),
        tool_call_count: 0,
        selection_receipt: None,
        runtime_skill_feedback: Vec::new(),
        agent_skill_feedback: Vec::new(),
        task_learning_feedback: Vec::new(),
        agent_tool_feedback: Vec::new(),
        authority: ProceduralFeedbackAuthorityV2::Empty,
        learning_evidence_digest: String::new(),
    };
    ev1.learning_evidence_digest = ev1.canonical_digest().unwrap();
    let mut rec_jobs = TranscriptTurnRecord::from_delta_with_learning_evidence(
        &key2,
        1,
        &delta2,
        Vec::new(),
        Some(ev1.clone()),
        now + 12,
    )
    .unwrap();
    rec_jobs.source_scope = Some(Box::new(access.clone()));
    let user_jobs_id = rec_jobs.input_messages[0].message_id.clone();
    platform
        .transcript_store()
        .append_authorized_transcript_intake_atomic(
            &TranscriptAppendIntent {
                record: rec_jobs,
                conversation_alias: None,
            },
            None,
            None,
            Vec::new(),
            None,
        )
        .unwrap();
    let t_jobs_key = TranscriptTurnHeader::storage_key_for(&key2, subject, "turn-jobs-1");
    let hdr_jobs: TranscriptTurnHeader = serde_json::from_value(
        platform
            .storage()
            .get_json(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &t_jobs_key)
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    let gov_identity = PostTurnGovernanceIdentityV2::new(
        space,
        subject,
        "cli",
        "conv-nv05c-jobs",
        "conv-nv05c-jobs",
        "turn-jobs-1",
    )
    .unwrap();
    let pending_gov = PostTurnGovernanceJob::pending(
        gov_identity.clone(),
        1,
        post_turn_governance_turn_header_digest(&hdr_jobs).unwrap(),
        sha("rt-bind-c"),
        PostTurnGovernanceExecutionBindingV1::Bound {
            binding_id: "bind-c".to_string(),
            binding_revision: 1,
        },
        PostTurnGovernancePrivacyAuthorityV1 {
            policy_schema_version: 1,
            exact_policy_digest: sha("priv-c"),
        },
        Vec::new(),
        0,
        3,
        now + 13,
    )
    .unwrap();
    let mut gov_idx = PostTurnGovernanceScopeIndexV4::empty(&gov_identity, now + 13);
    gov_idx
        .active_jobs
        .push(PostTurnGovernanceJobRefV2::from_job(&pending_gov));
    let pending_proc = ProceduralFeedbackJobV2::pending(
        ProceduralFeedbackIdentityV1::new(
            space,
            subject,
            "cli",
            "conv-nv05c-jobs",
            "conv-nv05c-jobs",
            "turn-jobs-1",
        )
        .unwrap(),
        1,
        post_turn_governance_turn_header_digest(&hdr_jobs).unwrap(),
        ev1.learning_evidence_digest.clone(),
        1,
        3,
        now + 13,
    )
    .unwrap();
    let mut proc_idx = ProceduralFeedbackScopeIndexV2::empty(
        &ProceduralProducerScopeV1 {
            memory_space_id: space.to_string(),
            mounted_subject_id: subject.to_string(),
            channel_id: "cli".to_string(),
            chat_id: "conv-nv05c-jobs".to_string(),
        },
        now + 13,
    )
    .unwrap();
    proc_idx
        .active_jobs
        .push(ProceduralFeedbackJobRefV2::from_job(&pending_proc));
    platform
        .storage()
        .commit(
            WriteBatch::new("seed-in-flight-jobs")
                .with_privilege(WritePrivilege::Retirement)
                .with_mutation(Mutation::PutJson {
                    namespace: POST_TURN_GOVERNANCE_JOB_NAMESPACE.to_string(),
                    key: pending_gov.job_id.clone(),
                    value: serde_json::to_value(&pending_gov).unwrap(),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE.to_string(),
                    key: gov_idx.scope_index_key.clone(),
                    value: serde_json::to_value(&gov_idx).unwrap(),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: PROCEDURAL_FEEDBACK_JOB_NAMESPACE.to_string(),
                    key: pending_proc.job_id.clone(),
                    value: serde_json::to_value(&pending_proc).unwrap(),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE.to_string(),
                    key: proc_idx.scope_index_key.clone(),
                    value: serde_json::to_value(&proc_idx).unwrap(),
                }),
        )
        .unwrap();

    let del_rep = platform
        .transcript_store()
        .delete_raw_in_scope(
            subject,
            &key2,
            &TranscriptLifecycleGranularity::Item {
                turn_id: "turn-jobs-1".to_string(),
                item_id: user_jobs_id,
            },
            now + 14,
            &tx_budget,
            Some(&access),
            &hooks,
        )
        .expect(
            "single-item DeleteRaw MUST atomically cancel in-flight jobs on newly settled turn",
        );
    assert!(!del_rep.mutation_report.learning_work_enqueued);
    let gov_after: PostTurnGovernanceJob = serde_json::from_value(
        platform
            .storage()
            .get_json(POST_TURN_GOVERNANCE_JOB_NAMESPACE, &pending_gov.job_id)
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(gov_after.status, PostTurnGovernanceJobStatusV2::Cancelled);
    let gov_idx_after: PostTurnGovernanceScopeIndexV4 = serde_json::from_value(
        platform
            .storage()
            .get_json(
                POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE,
                &gov_idx.scope_index_key,
            )
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    assert!(gov_idx_after.active_jobs.is_empty());
    assert_eq!(gov_idx_after.recent_terminal_jobs.len(), 1);
    let proc_after: ProceduralFeedbackJobV2 = serde_json::from_value(
        platform
            .storage()
            .get_json(PROCEDURAL_FEEDBACK_JOB_NAMESPACE, &pending_proc.job_id)
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(proc_after.status, ProceduralFeedbackJobStatusV1::Cancelled);
    let proc_idx_after: ProceduralFeedbackScopeIndexV2 = serde_json::from_value(
        platform
            .storage()
            .get_json(
                PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE,
                &proc_idx.scope_index_key,
            )
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    assert!(proc_idx_after.active_jobs.is_empty());
    assert_eq!(proc_idx_after.recent_terminal_jobs.len(), 1);

    // Case 3 (Finding #3): Turn with a ledger having empty method_task_contributions pointing to
    // a live Candidate Method experience MUST block single-item DeleteRaw.
    let begin2 = begin_intent(
        &key,
        "turn-cand-2",
        vec![
            user_item("teach method", now + 20),
            assistant_item("method noted", now + 21),
        ],
        now + 20,
    );
    let b2 = platform
        .transcript_store()
        .begin_turn_with_scope(
            subject,
            &begin2,
            &tx_budget,
            Some(Box::new(access.clone())),
            None,
        )
        .unwrap();
    let user2_id = b2.0.items[0].item_id.clone();
    platform
        .transcript_store()
        .finish_turn_with_chat_id(
            subject,
            &FinishTurnIntent {
                key: key.clone(),
                turn_id: "turn-cand-2".to_string(),
                terminal_status: TurnTerminalStatus::Completed,
                execution_observation: None,
                learning_input: None,
                selection_receipt_id: None,
                now_secs: now + 22,
            },
            &tx_budget,
            None,
            None,
        )
        .unwrap();
    let t2_key = TranscriptTurnHeader::storage_key_for(&key, subject, "turn-cand-2");
    let mut hdr2: TranscriptTurnHeader = serde_json::from_value(
        platform
            .storage()
            .get_json(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &t2_key)
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    let mut ev2 = PostTurnLearningEvidenceV3 {
        method_learning_inputs: Vec::new(),
        method_adoptions: Vec::new(),
        method_task_evaluations: Vec::new(),
        submitted_input_commitment: None,
        schema_version: POST_TURN_LEARNING_EVIDENCE_SCHEMA_VERSION,
        memory_space_id: space.to_string(),
        mounted_subject_id: subject.to_string(),
        conversation_id: "conv-nv05c".to_string(),
        turn_id: "turn-cand-2".to_string(),
        canonical_turn_digest: hdr2.canonical_turn_digest.clone().unwrap(),
        tool_call_count: 0,
        selection_receipt: None,
        runtime_skill_feedback: Vec::new(),
        agent_skill_feedback: Vec::new(),
        task_learning_feedback: Vec::new(),
        agent_tool_feedback: Vec::new(),
        authority: ProceduralFeedbackAuthorityV2::Empty,
        learning_evidence_digest: String::new(),
    };
    ev2.learning_evidence_digest = ev2.canonical_digest().unwrap();
    hdr2.learning_evidence = Some(Box::new(ev2.clone()));
    let proc2 = ProceduralFeedbackJobV2::pending(
        ProceduralFeedbackIdentityV1::new(
            space,
            subject,
            "cli",
            "conv-nv05c",
            "conv-nv05c",
            "turn-cand-2",
        )
        .unwrap(),
        2,
        post_turn_governance_turn_header_digest(&hdr2).unwrap(),
        ev2.learning_evidence_digest.clone(),
        1,
        3,
        now + 23,
    )
    .unwrap();
    let mut proc2_done = proc2.clone();
    proc2_done.apply_cancel(now + 24, "settled").unwrap();
    let exp_scope = AgentToolExperienceOwningScopeV1::Subject {
        mounted_subject_id: subject.to_string(),
    };
    let (proc_text, constraints) = (
        "1. Verify target URL host allowlist.\n2. Fetch payload and check HTTP status.",
        vec!["no_ssrf".to_string()],
    );
    let m_digest =
        canonical_agent_tool_method_content_digest("fetch_safe", proc_text, &constraints).unwrap();
    let mat = AgentToolExperienceRevisionMaterialV4::build(
        space,
        exp_scope.clone(),
        "registry:c",
        AgentToolRegistryScope::Global,
        "tool:c",
        "schema:c",
        1,
        AgentToolExperienceBodyV1::Method {
            task_signature: "fetch_safe".to_string(),
            procedure: proc_text.to_string(),
            constraints,
            sources: vec![AgentToolMethodSourceRefV2::ProducerDeclaration {
                source_job_id: proc2.job_id.clone(),
                method_id: "m-1".to_string(),
                method_digest: m_digest,
                execution_refs: Vec::new(),
            }],
            usage_contributions: Vec::new(),
        },
        AgentToolExperienceStatus::Candidate,
        MemoryPrivacyClass::SharedWithSubject,
        now + 24,
        now + 24,
        None,
    )
    .unwrap();
    let head = AgentToolExperienceOwnerHeadV3::build(
        space,
        exp_scope,
        mat.owner_ref.clone(),
        1,
        vec![AgentToolExperienceRetainedRevisionDigestV3::from_material(&mat).unwrap()],
    )
    .unwrap();
    let ledger = ProceduralFeedbackApplicationLedgerV3::build(
        &proc2,
        vec![ProceduralAppliedOwnerBindingV1::AgentToolExperience {
            owner_revision: mat.owner_revision_ref(),
            content_digest: mat.content_digest.clone(),
        }],
        vec![],
        vec![],
        vec![],
        1,
        None,
        now + 25,
    )
    .unwrap();
    assert!(ledger.method_task_contributions.is_empty());
    platform
        .storage()
        .commit(
            WriteBatch::new("seed-candidate-method")
                .with_privilege(WritePrivilege::Retirement)
                .with_mutation(Mutation::PutJson {
                    namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
                    key: t2_key,
                    value: serde_json::to_value(&hdr2).unwrap(),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: PROCEDURAL_FEEDBACK_JOB_NAMESPACE.to_string(),
                    key: proc2_done.job_id.clone(),
                    value: serde_json::to_value(&proc2_done).unwrap(),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE.to_string(),
                    key: mat.physical_key.clone(),
                    value: serde_json::to_value(&mat).unwrap(),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE.to_string(),
                    key: head.physical_key.clone(),
                    value: serde_json::to_value(&head).unwrap(),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE.to_string(),
                    key: ledger.job_id.clone(),
                    value: serde_json::to_value(&ledger).unwrap(),
                }),
        )
        .unwrap();
    let cand_err = platform
        .transcript_store()
        .delete_raw_in_scope(
            subject,
            &key,
            &TranscriptLifecycleGranularity::Item {
                turn_id: "turn-cand-2".to_string(),
                item_id: user2_id,
            },
            now + 26,
            &tx_budget,
            Some(&access),
            &hooks,
        )
        .expect_err("live Candidate Method experience (even with empty method_task_contributions) MUST block single-item DeleteRaw");
    assert_eq!(cand_err.stage(), "post_turn_learning_source_fence");
}
