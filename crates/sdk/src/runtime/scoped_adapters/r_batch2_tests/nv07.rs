use super::*;

#[test]
fn nv07_aux_manifest_replay_and_cross_conversation_exact_scope_learning_wake() {
    let space = "space:nv07-core";
    let subject = "subject:nv07-core";
    let (platform, access) = open_bound_platform(space, subject);
    let now = current_unix_secs().max(1_700_000_000);
    let rt_budget = platform.current_runtime_budget(now);
    let tx_budget = rt_budget.transcript_governance_budget.clone();

    // Target conversation has an explicit external_thread_id DIFFERENT from platform's event_scope().chat_id ("chat-r2").
    let key = ConversationKey::new(space, "cli", "conv-nv07-other").unwrap();
    platform
        .transcript_store()
        .create_conversation(
            subject,
            &CreateConversationIntent {
                key: key.clone(),
                title: Some("nv07 cross-conv".to_string()),
                external_thread_id: Some("ext-chat-nv07".to_string()),
                now_secs: now,
            },
            Some(&access),
        )
        .unwrap();

    // Part A (F-16): AuxManifest 4-tuple ordering, orphan exclusion, tamper fail-closed via ScopedStoragePlatform.
    let begin = begin_intent(
        &key,
        "turn-attr-1",
        vec![
            user_item("hello attr", now),
            assistant_item("reply attr", now + 1),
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
                turn_id: "turn-attr-1".to_string(),
                terminal_status: TurnTerminalStatus::Completed,
                execution_observation: None,
                learning_input: None,
                selection_receipt_id: None,
                now_secs: now + 2,
            },
            &tx_budget,
            Some("ext-chat-nv07"),
            None,
        )
        .unwrap();
    let rec = platform
        .transcript_store()
        .get_turn(&key, subject, "turn-attr-1")
        .unwrap()
        .unwrap();
    let asst_msg_id = rec.assistant_messages[0].message.message_id.clone();

    let attr_late = make_attr(&key, "turn-attr-1", Some(&asst_msg_id), "attr-a", now + 20);
    let attr_early = make_attr(&key, "turn-attr-1", Some(&asst_msg_id), "attr-z", now + 10);
    let attr_turn = make_attr(&key, "turn-attr-1", None, "attr-t", now + 30);
    platform
        .upsert_transcript_attrs(
            &key,
            subject,
            &[attr_late.clone(), attr_early.clone(), attr_turn],
        )
        .unwrap();

    let disclosure = sha("nv07-disclosure");
    let (slice, _, _) = platform
        .redacted_replay_page(
            &key,
            &access,
            None,
            10,
            TranscriptReplayView::HostUi,
            &disclosure,
        )
        .unwrap();
    let replay_ids: Vec<&str> = slice.turns[0].assistant_messages[0]
        .message
        .attrs
        .iter()
        .map(|a| a.attr_id.as_str())
        .collect();
    assert_eq!(replay_ids, vec!["attr-z", "attr-a"]);

    // Inject unindexed orphan attr -> redacted_replay_page MUST exclude it.
    let orphan_attr = make_attr(
        &key,
        "turn-attr-1",
        Some(&asst_msg_id),
        "attr-orphan",
        now + 5,
    );
    let orphan_key = transcript_attr_storage_key(&key, subject, &orphan_attr);
    platform
        .storage()
        .commit(
            WriteBatch::new("inject-orphan-attr")
                .with_privilege(WritePrivilege::Retirement)
                .with_mutation(Mutation::PutJson {
                    namespace: "conversation_transcript_attr".to_string(),
                    key: orphan_key,
                    value: serde_json::to_value(&orphan_attr).unwrap(),
                }),
        )
        .unwrap();
    let (slice_after_orphan, _, _) = platform
        .redacted_replay_page(
            &key,
            &access,
            None,
            10,
            TranscriptReplayView::HostUi,
            &disclosure,
        )
        .unwrap();
    let ids_after_orphan: Vec<&str> = slice_after_orphan.turns[0].assistant_messages[0]
        .message
        .attrs
        .iter()
        .map(|a| a.attr_id.as_str())
        .collect();
    assert_eq!(ids_after_orphan, vec!["attr-z", "attr-a"]);

    // Tamper indexed attr payload (content_sha256 mismatch) -> redacted_replay_page MUST fail closed!
    let indexed_key = transcript_attr_storage_key(&key, subject, &attr_early);
    let mut tampered = attr_early.clone();
    tampered.value = json!({"tag": "tampered"});
    platform
        .storage()
        .commit(
            WriteBatch::new("tamper-indexed-attr")
                .with_privilege(WritePrivilege::Retirement)
                .with_mutation(Mutation::PutJson {
                    namespace: "conversation_transcript_attr".to_string(),
                    key: indexed_key,
                    value: serde_json::to_value(&tampered).unwrap(),
                }),
        )
        .unwrap();
    let tamper_err = platform
        .redacted_replay_page(
            &key,
            &access,
            None,
            10,
            TranscriptReplayView::HostUi,
            &disclosure,
        )
        .expect_err("tampered indexed attr MUST fail closed on redacted_replay_page");
    assert_eq!(tamper_err.stage(), "conversation_transcript_aux");

    // Part B (F-15): batch_enqueues_learning_work Pending vs Cancelled + cross-conversation ExactScope wake!
    let gov_id = PostTurnGovernanceIdentityV2::new(
        space,
        subject,
        "cli",
        "ext-chat-nv07",
        "conv-nv07-other",
        "turn-attr-1",
    )
    .unwrap();
    let pending_gov = PostTurnGovernanceJob::pending(
        gov_id,
        1,
        sha("tx-digest-1"),
        sha("rt-binding-1"),
        PostTurnGovernanceExecutionBindingV1::Bound {
            binding_id: "bind-nv07".to_string(),
            binding_revision: 1,
        },
        PostTurnGovernancePrivacyAuthorityV1 {
            policy_schema_version: 1,
            exact_policy_digest: sha("privacy-policy"),
        },
        Vec::new(),
        0,
        3,
        now,
    )
    .unwrap();
    assert_eq!(pending_gov.status, PostTurnGovernanceJobStatusV2::Pending);
    assert!(batch_enqueues_learning_work(&[Mutation::PutJson {
        namespace: POST_TURN_GOVERNANCE_JOB_NAMESPACE.to_string(),
        key: pending_gov.job_id.clone(),
        value: serde_json::to_value(&pending_gov).unwrap(),
    }]));
    let cancelled_gov = pending_gov.cancel("transcript_masked", now + 1).unwrap();
    assert_eq!(
        cancelled_gov.status,
        PostTurnGovernanceJobStatusV2::Cancelled
    );
    assert!(!batch_enqueues_learning_work(&[Mutation::PutJson {
        namespace: POST_TURN_GOVERNANCE_JOB_NAMESPACE.to_string(),
        key: cancelled_gov.job_id.clone(),
        value: serde_json::to_value(&cancelled_gov).unwrap(),
    }]));
    assert!(batch_enqueues_learning_work(&[Mutation::PutJson {
        namespace: PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE.to_string(),
        key: "root-key".to_string(),
        value: json!({}),
    }]));

    let registry_digest = format!(
        "sha256:{}",
        platform
            .subject_authority()
            .unwrap()
            .read_stamp()
            .authority_digest
    );
    let exact_id = MemoryLearningAttachmentIdentity::new(
        platform.learning_store_authority_digest(),
        registry_digest,
        space.to_string(),
        subject.to_string(),
        "cli".to_string(),
        "ext-chat-nv07".to_string(),
    );
    let wide_count = Arc::new(AtomicUsize::new(0));
    let wide_sink: Arc<dyn MemoryLearningWakeSink> =
        Arc::new(CountingWakeSink(Arc::clone(&wide_count)));
    let exact_count = Arc::new(AtomicUsize::new(0));
    let exact_sink: Arc<dyn MemoryLearningWakeSink> =
        Arc::new(CountingWakeSink(Arc::clone(&exact_count)));
    platform.learning_wake_registry.register(
        exact_id.clone(),
        LearningWakeScopeMode::SubjectWide,
        Arc::clone(&wide_sink),
    );
    platform.learning_wake_registry.register(
        exact_id,
        LearningWakeScopeMode::ExactScope,
        Arc::clone(&exact_sink),
    );

    // Mask on a plain turn without producer-backed learning_evidence -> 0 spurious wakes!
    let _ = platform
        .apply_lifecycle_request(
            subject,
            &TranscriptLifecycleRequest {
                key: key.clone(),
                turn_id: Some("turn-attr-1".to_string()),
                transition: TranscriptLifecycleTransition::Mask,
                reason: "mask_plain".to_string(),
                requested_by: subject.to_string(),
                requested_at: now + 50,
            },
        )
        .unwrap();
    assert_eq!(wide_count.load(Ordering::SeqCst), 0);
    assert_eq!(exact_count.load(Ordering::SeqCst), 0);

    // Register procedural producer + attach producer-backed turn -> Mask advances validity root & wakes BOTH sinks!
    ProceduralStore::new(platform.storage().clone())
        .prepare_procedural_selection_authority(space, now + 55, &rt_budget)
        .unwrap();
    let prod_scope = ProceduralProducerScopeV1 {
        memory_space_id: space.to_string(),
        mounted_subject_id: subject.to_string(),
        channel_id: "cli".to_string(),
        chat_id: "ext-chat-nv07".to_string(),
    };
    let tool = ProceduralProducerToolV1 {
        registry_ref: AgentToolRegistryRef {
            registry_id: "registry:test".to_string(),
            fingerprint: "fp:test".to_string(),
            scope: AgentToolRegistryScope::Global,
        },
        tool_id: "tool:test".to_string(),
        schema_fingerprint: "schema:test".to_string(),
    };
    let mut prod_event_scope = platform.event_scope().clone();
    prod_event_scope.chat_id = "ext-chat-nv07".to_string();
    let (binding, _, _) = control_procedural_producer(
        platform.storage(),
        &prod_event_scope,
        &rt_budget,
        MemoryMutationOperationIdentity::new(
            "op-prod-nv07",
            space,
            subject,
            "governor:test",
            MemoryMutationOperationKind::ProceduralProducerControl,
        )
        .unwrap(),
        ProceduralProducerSpecV1 {
            method_evaluators: Vec::new(),
            binding_id: "source:nv07".to_string(),
            scope: prod_scope,
            principal: ProceduralProducerPrincipalV1::LocalCapability {
                capability_id: "executor:nv07".to_string(),
            },
            source_authority: ProceduralProducerSourceAuthorityV1::RuntimeObservation,
            claims: ProceduralProducerClaimsV1 {
                method_learning_materials: false,
                method_adoptions: false,
                method_task_evaluations: false,
                execution_facts: true,
                method_declarations: false,
                usage_feedback: true,
                source_classifications: vec![ProceduralSourceSensitivity::NonPrivate],
            },
            tools: vec![tool],
            source_config_ref: "synthetic:nv07".to_string(),
        },
        ProceduralProducerStateV1::Active,
        None,
        now + 55,
        &[],
    )
    .unwrap();

    let delta2 = CanonicalTurnDelta {
        turn_id: "turn-wake-2".to_string(),
        conversation: ConversationScope {
            channel: "cli".to_string(),
            chat_id: "ext-chat-nv07".to_string(),
            conversation_id: Some("conv-nv07-other".to_string()),
        },
        subject: subject.to_string(),
        delivery_status: MemoryTurnDeliveryStatus::Delivered,
        source: test_source(),
        actor: None,
        input_messages: vec![TranscriptInputMessage::user("wake me").with_observed_at(now + 60)],
        assistant_messages: vec![TranscriptAssistantMessage::complete(
            TranscriptInputMessage::assistant("ok").with_observed_at(now + 61),
        )],
        tool_observations: vec![ToolObservationDigest {
            observation_id: "obs-nv07".to_string(),
            call_id: "call-nv07".to_string(),
            tool_name: "tool:test".to_string(),
            summary: "ok".to_string(),
            external_content: false,
        }],
        external_content_used: false,
        candidate_ids: Vec::new(),
    };
    let mut ev2 = PostTurnLearningEvidenceV3 {
        method_learning_inputs: Vec::new(),
        method_adoptions: Vec::new(),
        method_task_evaluations: Vec::new(),
        submitted_input_commitment: Some(sha("commit-nv07-2")),
        schema_version: POST_TURN_LEARNING_EVIDENCE_SCHEMA_VERSION,
        memory_space_id: space.to_string(),
        mounted_subject_id: subject.to_string(),
        conversation_id: "conv-nv07-other".to_string(),
        turn_id: "turn-wake-2".to_string(),
        canonical_turn_digest: canonical_turn_learning_digest(&delta2).unwrap(),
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
                observation_id: "obs-nv07".to_string(),
                call_id: "call-nv07".to_string(),
                outcome: ToolExecutionOutcome::Succeeded,
                source_sensitivity: ProceduralSourceSensitivity::NonPrivate,
                started_at: Some(now + 60),
                completed_at: Some(now + 60),
            }],
            method_evidence: Vec::new(),
            submitted_method_count: 0,
            rejected_methods: Vec::new(),
        }],
        authority: ProceduralFeedbackAuthorityV2::Producer {
            producer_revision: binding.revision_ref().unwrap(),
            source_authority: binding.spec.source_authority.clone(),
            confirmation: None,
        },
        learning_evidence_digest: String::new(),
    };
    ev2.learning_evidence_digest = ev2.canonical_digest().unwrap();
    let mut rec2 = TranscriptTurnRecord::from_delta_with_learning_evidence(
        &key,
        2,
        &delta2,
        Vec::new(),
        Some(ev2.clone()),
        now + 62,
    )
    .unwrap();
    rec2.source_scope = Some(Box::new(access));
    let pstore = ProceduralStore::new(platform.storage().clone());
    let store_incarnation = pstore.procedural_store_incarnation(space).unwrap();
    let prod_rev = binding.revision_ref().unwrap();
    let current_head: bm_core::memory::ProceduralProducerHeadV1 = platform
        .storage()
        .with_snapshot(|snap| {
            let raw = snap
                .get_json(
                    crate::runtime::recall_store::PROCEDURAL_PRODUCER_HEAD_NAMESPACE,
                    &prod_rev.binding_key,
                )?
                .unwrap();
            Ok(serde_json::from_value(raw).unwrap())
        })
        .unwrap();
    let intake_proof = crate::runtime::procedural_store::selection::ProceduralIntakeProof {
        store_authority_digest: platform.learning_store_authority_digest(),
        store_incarnation,
        current_head,
        evidence: ev2.clone(),
        source_preconditions: Vec::new(),
    };
    platform
        .transcript_store()
        .append_authorized_transcript_intake_atomic(
            &TranscriptAppendIntent {
                record: rec2,
                conversation_alias: None,
            },
            None,
            Some(&intake_proof),
            Vec::new(),
            None,
        )
        .unwrap();

    let t2_key = TranscriptTurnHeader::storage_key_for(&key, subject, "turn-wake-2");
    let hdr2: TranscriptTurnHeader = serde_json::from_value(
        platform
            .storage()
            .get_json(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &t2_key)
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    let pending_proc = ProceduralFeedbackJobV2::pending(
        ProceduralFeedbackIdentityV1::new(
            space,
            subject,
            "cli",
            "ext-chat-nv07",
            "conv-nv07-other",
            "turn-wake-2",
        )
        .unwrap(),
        2,
        post_turn_governance_turn_header_digest(&hdr2).unwrap(),
        ev2.learning_evidence_digest,
        1,
        3,
        now + 63,
    )
    .unwrap();
    assert!(batch_enqueues_learning_work(&[Mutation::PutJson {
        namespace: PROCEDURAL_FEEDBACK_JOB_NAMESPACE.to_string(),
        key: pending_proc.job_id.clone(),
        value: serde_json::to_value(&pending_proc).unwrap(),
    }]));
    let mut cancelled_proc = pending_proc.clone();
    assert!(cancelled_proc
        .apply_cancel(now + 64, "transcript_masked")
        .unwrap());
    assert!(!batch_enqueues_learning_work(&[Mutation::PutJson {
        namespace: PROCEDURAL_FEEDBACK_JOB_NAMESPACE.to_string(),
        key: cancelled_proc.job_id.clone(),
        value: serde_json::to_value(&cancelled_proc).unwrap(),
    }]));

    let _ = platform
        .apply_lifecycle_request(
            subject,
            &TranscriptLifecycleRequest {
                key: key.clone(),
                turn_id: Some("turn-wake-2".to_string()),
                transition: TranscriptLifecycleTransition::Mask,
                reason: "mask_producer_backed".to_string(),
                requested_by: subject.to_string(),
                requested_at: now + 70,
            },
        )
        .unwrap();
    assert!(
        wide_count.load(Ordering::SeqCst) >= 1,
        "apply_lifecycle_request advancing ProceduralSubjectValidityRootV1 MUST wake SubjectWide sink"
    );
    assert!(
        exact_count.load(Ordering::SeqCst) >= 1,
        "apply_lifecycle_request on cross-conversation key MUST wake ExactScope sink for target external_thread_id"
    );
}

#[cfg(feature = "nonproduction-replay-harness")]
#[test]
fn nv07_runtime_replay_transcript_aux_manifest_e2e() {
    let owner = "owner-nv07";
    let agent = "agent-nv07";
    let space = default_memory_space_id(owner);
    let subject = default_agent_subject_id(agent);
    let now = current_unix_secs().max(1_700_000_000);
    let cfg = StoreBackendConfig::in_memory(
        ProfileId::native_dev_full().expect("native dev-full profile"),
    )
    .unwrap();
    let platform = ScopedStoragePlatform::open_in_memory(cfg)
        .unwrap()
        .with_scope(
            StoreEventScope::new(agent, &subject, "cli", "conv-nv07")
                .with_memory_space(space.clone()),
        );
    let handle = MemoryStoreHandle::from_nonproduction_store_platform(platform.clone());
    let runtime = MemoryRuntime::builder()
        .identity(MemoryIdentity::new(agent, owner).unwrap())
        .scope(MemoryScope::new("cli", "conv-nv07").unwrap())
        .store(handle)
        .clock(Arc::new(FixedClock(now)))
        .capability_policy(MemoryCapabilityPolicy::strict_profile())
        .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
        .build()
        .unwrap();
    let key = ConversationKey::new(&space, "cli", "conv-nv07").unwrap();
    let tx_budget = platform
        .current_runtime_budget(now)
        .transcript_governance_budget;
    let reg = SubjectRegistry::single_agent_default(owner, agent).unwrap();
    let scoped = SubjectScopedRuntime::single_agent_default(owner, agent, None).unwrap();
    let access = PrivateFactScope::resolve(&reg, &scoped).unwrap();
    let begin = begin_intent(
        &key,
        "turn-e2e-1",
        vec![
            user_item("hello e2e", now),
            assistant_item("reply e2e", now + 1),
        ],
        now,
    );
    platform
        .transcript_store()
        .begin_turn_with_scope(&subject, &begin, &tx_budget, Some(Box::new(access)), None)
        .unwrap();
    platform
        .transcript_store()
        .finish_turn_with_chat_id(
            &subject,
            &FinishTurnIntent {
                key: key.clone(),
                turn_id: "turn-e2e-1".to_string(),
                terminal_status: TurnTerminalStatus::Completed,
                execution_observation: None,
                learning_input: None,
                selection_receipt_id: None,
                now_secs: now + 2,
            },
            &tx_budget,
            Some("conv-nv07"),
            None,
        )
        .unwrap();
    let rec = platform
        .transcript_store()
        .get_turn(&key, &subject, "turn-e2e-1")
        .unwrap()
        .unwrap();
    let asst_msg_id = rec.assistant_messages[0].message.message_id.clone();
    let attr_late = make_attr(&key, "turn-e2e-1", Some(&asst_msg_id), "attr-a", now + 20);
    let attr_early = make_attr(&key, "turn-e2e-1", Some(&asst_msg_id), "attr-z", now + 10);
    platform
        .upsert_transcript_attrs(&key, &subject, &[attr_late, attr_early])
        .unwrap();
    let replay_rep = runtime
        .replay_transcript(MemoryTranscriptReplayRequest {
            memory_space_id: space,
            channel_id: "cli".to_string(),
            conversation_id: "conv-nv07".to_string(),
            cursor: None,
            limit: 10,
            view: TranscriptReplayView::HostUi,
        })
        .unwrap();
    let timeline_rep = runtime
        .query_transcript_timeline(MemoryTranscriptTimelineRequest {
            channel_id: "cli".to_string(),
            conversation_id: "conv-nv07".to_string(),
            anchor: TranscriptTimelineAnchor::Latest,
            limit: 10,
            cursor: None,
            view: TranscriptReplayView::HostUi,
        })
        .unwrap();
    let replay_ids: Vec<&str> = replay_rep.slice.turns[0].assistant_messages[0]
        .message
        .attrs
        .iter()
        .map(|a| a.attr_id.as_str())
        .collect();
    let timeline_ids: Vec<&str> = timeline_rep.page.turns[0].assistant_messages[0]
        .message
        .attrs
        .iter()
        .map(|a| a.attr_id.as_str())
        .collect();
    assert_eq!(replay_ids, vec!["attr-z", "attr-a"]);
    assert_eq!(replay_ids, timeline_ids);
}
