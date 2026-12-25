use super::*;
use bm_core::memory::{MemoryMutationOperationIdentity, MemoryMutationOperationKind};

fn request(
    rt: &MemoryRuntime,
    through: u64,
    id: &str,
    governance: bool,
) -> MemoryConversationCompactionRequest {
    MemoryConversationCompactionRequest {
        key: ConversationKey::new(rt.memory_space_id(), "chat", "long").unwrap(),
        through_sequence: through,
        operation: MemoryMutationOperationIdentity::new(
            id,
            rt.memory_space_id(),
            rt.subject_id(),
            rt.scoped_runtime().actor_subject_id.as_str(),
            MemoryMutationOperationKind::ConversationCompaction,
        )
        .unwrap(),
        request_governance: governance,
    }
}

fn projection(rt: &MemoryRuntime, brief: bool) -> MemoryProjectionOutput {
    try_projection(rt, brief, MemoryRecallTemporalOperation::Current).unwrap()
}

fn try_projection(
    rt: &MemoryRuntime,
    brief: bool,
    temporal_operation: MemoryRecallTemporalOperation,
) -> Result<MemoryProjectionOutput> {
    if brief {
        rt.project_brief(MemoryBriefProjectionRequest {
            binding: ProceduralProjectionBindingV1::Turn {
                turn_id: "brief-after-checkpoint".into(),
            },
            temporal_operation,
            user_query: "history".into(),
            system_max_len: 4096,
            max_episodic_pulses: 0,
            max_factual_items: 0,
            include_procedural_hints: false,
            pressure: PressureLevel::Normal,
            mode_input: Default::default(),
            structured_query_facets: Vec::new(),
            tool_registry_refs: Vec::new(),
        })
    } else {
        rt.project(MemoryProjectionRequest {
            binding: ProceduralProjectionBindingV1::Turn {
                turn_id: "normal-after-checkpoint".into(),
            },
            temporal_operation,
            user_query: "history".into(),
            system_max_len: 4096,
            recent_messages_limit: 8,
            pressure: PressureLevel::Normal,
            mode_input: Default::default(),
            structured_query_facets: Vec::new(),
            tool_registry_refs: Vec::new(),
        })
    }
}

struct Model<F>(F);
impl<F: FnMut(&str, &str) -> Result<String>> ConversationCompactionModel for Model<F> {
    fn summarize(&mut self, previous: &str, dialogue: &str) -> Result<String> {
        (self.0)(previous, dialogue)
    }
}

#[test]
fn public_checkpoint_300_routes_only_the_301st_turn_and_masks_durable_receipts_after_reopen() {
    const MARK: &str = "origin-withdrawal-esp-6af";
    let flash = Arc::new(Flash::default());
    let fw = Arc::new(Firmware::default());
    let rt = runtime(flash.clone(), fw.clone());
    for i in 1..=300 {
        let mut item = turn(&rt, "long", i);
        if i == 1 {
            item.turn.input_messages[0].content = MARK.into();
        }
        rt.finalize_turn(item).unwrap();
    }
    let req = request(&rt, 300, "prefix300", true);
    let (first, peak, largest) =
        allocation::measure(|| rt.compact_conversation(req.clone()).unwrap());
    eprintln!(
        "{} compaction_300_peak={} largest_allocation={}",
        profile().as_str(),
        peak,
        largest
    );
    assert!((peak as u64) <= fw.heap.load(SeqCst) && (largest as u64) <= fw.largest.load(SeqCst));
    assert!(!first.replayed && first.governance_requested);
    for brief in [false, true] {
        let result = projection(&rt, brief);
        let receipt = result
            .report()
            .selection_receipt()
            .expect("signed turn projection");
        assert_eq!(
            receipt.identity.turn_id,
            if brief {
                "brief-after-checkpoint"
            } else {
                "normal-after-checkpoint"
            }
        );
        assert_eq!(receipt.identity.conversation_id, "long");
        assert_eq!(receipt.identity.mounted_subject_id, rt.subject_id());
        assert_eq!(
            receipt.receipt_ref,
            receipt.canonical_receipt_ref().unwrap()
        );
        assert!(result
            .provider_payload()
            .system_memory_block()
            .contains(MARK));
        assert!(result.provider_payload().recent_messages().is_empty());
        let historical = try_projection(
            &rt,
            brief,
            MemoryRecallTemporalOperation::HistoricalAsOf {
                as_of_time: 1_800_000_001,
            },
        )
        .err()
        .expect("historical projection is unavailable on ESP");
        assert_eq!(historical.stage(), "governed_historical_recall");
        assert_eq!(
            historical.class(),
            Some(bm_core::ErrorClass::CapabilityUnavailable)
        );
        assert!(matches!(
            historical,
            Error::CapabilityUnavailable {
                stage: "governed_historical_recall",
                reason: bm_core::CapabilityUnavailableReason::ForbiddenByProfile,
                ..
            }
        ));
    }
    rt.finalize_turn(turn(&rt, "long", 301)).unwrap();
    assert_eq!(project(&rt, 8), ["input 301", "output 301"]);
    let brief = projection(&rt, true);
    assert!(brief.provider_payload().recent_messages().is_empty());
    assert!(brief
        .provider_payload()
        .system_memory_block()
        .contains(MARK));
    let page = replay(&rt, "long", 1, None);
    assert_eq!(
        page.slice.turns[0].input_messages[0].content.as_deref(),
        Some(MARK)
    );
    drop(rt);
    let rt = runtime(flash.clone(), fw.clone());
    let retry = rt.compact_conversation(req.clone()).unwrap();
    assert!(retry.replayed && retry.governance_requested);
    assert_eq!(retry.receipt, first.receipt);
    assert!(rt
        .compact_conversation(MemoryConversationCompactionRequest {
            through_sequence: 299,
            ..req.clone()
        })
        .is_err());
    let source = turn(&rt, "long", 1).turn.turn_id;
    transition(
        &rt,
        TranscriptLifecycleTransition::Mask,
        Some(source.clone()),
    );
    drop(rt);
    let rt = runtime(flash, fw);
    let retry = rt.compact_conversation(req).unwrap();
    assert!(retry.replayed);
    assert!(!projection(&rt, false)
        .provider_payload()
        .system_memory_block()
        .contains(MARK));
    assert!(!projection(&rt, true)
        .provider_payload()
        .system_memory_block()
        .contains(MARK));
    transition(&rt, TranscriptLifecycleTransition::DeleteRaw, Some(source));
    assert!(!projection(&rt, false)
        .provider_payload()
        .system_memory_block()
        .contains(MARK));
}

#[test]
fn model_callbacks_allow_concurrent_suffix_and_reject_withdrawal_before_the_checkpoint_commit() {
    let flash = Arc::new(Flash::default());
    let fw = Arc::new(Firmware::default());
    let rt = runtime(flash.clone(), fw.clone());
    let other = runtime(flash.clone(), fw.clone());
    rt.finalize_turn(turn(&rt, "long", 1)).unwrap();
    let mut calls = 0;
    let mut append = Model(|_prev: &str, dialogue: &str| {
        assert!(dialogue.contains("input 1"));
        calls += 1;
        other.finalize_turn(turn(&other, "long", 2))?;
        Ok("durable public summary".into())
    });
    let req = request(&rt, 1, "append-during-model", false);
    rt.compact_conversation_with_model(req.clone(), &mut append)
        .unwrap();
    assert_eq!(calls, 1);
    assert_eq!(project(&rt, 8), ["input 2", "output 2"]);
    let req = request(&rt, 2, "delete-during-model", false);
    let mut revoke = Model(|prev: &str, dialogue: &str| {
        assert_eq!(prev, "durable public summary");
        assert!(dialogue.contains("input 2"));
        transition(
            &other,
            TranscriptLifecycleTransition::DeleteRaw,
            Some(turn(&other, "long", 1).turn.turn_id),
        );
        Ok("must never publish".into())
    });
    assert!(rt
        .compact_conversation_with_model(req.clone(), &mut revoke)
        .is_err());
    drop(rt);
    let rt = runtime(flash, fw);
    let projection = projection(&rt, false);
    assert!(!projection
        .provider_payload()
        .system_memory_block()
        .contains("must never publish"));
    assert!(!projection
        .provider_payload()
        .system_memory_block()
        .contains("durable public summary"));
    assert!(!rt.compact_conversation(req).unwrap().replayed);
}

#[test]
fn foreign_model_inputs_never_reach_the_fold_or_a_governance_job_and_replay_rechecks_authority() {
    let flash = Arc::new(Flash::default());
    let fw = Arc::new(Firmware::default());
    let rt = runtime(flash.clone(), fw.clone());
    let mut external = turn(&rt, "long", 1);
    external.turn.external_content_used = true;
    external.turn.input_messages[0].content = "transient-vision".into();
    external.turn.assistant_messages[0].message.content = "unattested-reply".into();
    let mut hidden = turn(&rt, "long", 2);
    hidden.turn.input_messages[0].authority = MemoryEvidenceAuthority::PrivateGardenInternal;
    hidden.turn.input_messages[0].content = "hidden-private-origin".into();
    hidden.turn.delivery_status = MemoryTurnDeliveryStatus::UserOnly;
    hidden.turn.assistant_messages.clear();
    for turn in [external.turn, hidden.turn] {
        rt.commit_transcript(MemoryTranscriptCommitRequest {
            turn,
            host_refs: Vec::new(),
        })
        .unwrap();
    }
    let mut forbidden =
        Model(|_: &str, _: &str| -> Result<String> { panic!("unauthorized model input") });
    let req = request(&rt, 2, "private-prefix", true);
    let observed = rt
        .compact_conversation_with_model(req.clone(), &mut forbidden)
        .unwrap();
    assert!(!observed.governance_requested);
    let mut third = turn(&rt, "long", 3);
    third.turn.input_messages[0].content = "visible source".into();
    let tid = third.turn.turn_id.clone();
    rt.commit_transcript(MemoryTranscriptCommitRequest {
        turn: third.turn,
        host_refs: Vec::new(),
    })
    .unwrap();
    let gov_id = bm_core::memory::PostTurnGovernanceIdentityV2::new(
        rt.memory_space_id(),
        rt.subject_id(),
        "chat",
        "test",
        "long",
        &tid,
    )
    .unwrap()
    .job_id();
    let status = || {
        rt.governance_job_status(MemoryGovernanceJobStatusRequest {
            job_id: gov_id.clone(),
        })
    };
    assert!(status().is_err());
    let mut allow = Model(|prev: &str, dialogue: &str| {
        assert_eq!(prev, "");
        assert!(dialogue.contains("visible source"));
        assert!(
            !dialogue.contains("transient-vision")
                && !dialogue.contains("unattested-reply")
                && !dialogue.contains("hidden-private-origin")
        );
        Ok("allowed summary".into())
    });
    let next = request(&rt, 3, "enqueue-governance", true);
    let accepted = rt
        .compact_conversation_with_model(next.clone(), &mut allow)
        .unwrap();
    assert!(accepted.governance_requested);
    let job = status().unwrap().job;
    assert_eq!(job.identity.turn_id, tid);
    assert!(rt.compact_conversation(next.clone()).unwrap().replayed);
    assert_eq!(status().unwrap().job.state_revision, job.state_revision);
    let restricted = MemoryRuntime::builder()
        .identity(rt.identity().clone())
        .scope(rt.scope().clone())
        .capability_policy(MemoryCapabilityPolicy {
            transcript_compact_enabled: false,
            ..rt.config().capability_policy.clone()
        })
        .store(handle(flash.clone(), fw.clone()).unwrap())
        .build()
        .unwrap();
    assert_eq!(
        restricted.compact_conversation(req).unwrap_err().stage(),
        "memory_capability_gate"
    );
    let model_forbidden = MemoryRuntime::builder()
        .identity(rt.identity().clone())
        .scope(rt.scope().clone())
        .privacy_policy(MemoryPrivacyPolicy {
            governance_model_disclosure_allowed: false,
            ..rt.config().privacy_policy.clone()
        })
        .store(handle(flash, fw).unwrap())
        .build()
        .unwrap();
    assert!(model_forbidden
        .compact_conversation_with_model(next.clone(), &mut forbidden)
        .is_err());
    assert!(
        !model_forbidden
            .compact_conversation(next)
            .unwrap()
            .governance_requested
    );
}

#[test]
fn power_loss_publishes_both_checkpoint_and_operation_receipt_or_neither() {
    for (cut, committed) in [(Cut::TornSeal, false), (Cut::Sealed, true)] {
        let flash = Arc::new(Flash::default());
        let fw = Arc::new(Firmware::default());
        let rt = runtime(flash.clone(), fw.clone());
        rt.finalize_turn(turn(&rt, "long", 1)).unwrap();
        let req = request(&rt, 1, "recover-checkpoint", false);
        flash.arm(cut);
        assert_eq!(
            rt.compact_conversation(req.clone()).unwrap_err().stage(),
            "test_power_cut"
        );
        drop(rt);
        let rt = runtime(flash, fw);
        assert_eq!(project(&rt, 2).is_empty(), committed);
        assert_eq!(rt.compact_conversation(req).unwrap().replayed, committed);
        assert!(project(&rt, 2).is_empty());
    }
}

#[test]
fn a_readable_prefix_rejects_a_fold_without_its_own_working_set_then_recovers() {
    let flash = Arc::new(Flash::default());
    let fw = Arc::new(Firmware::default());
    let rt = runtime(flash.clone(), fw.clone());
    rt.finalize_turn(turn(&rt, "long", 1)).unwrap();
    fw.heap.store(40 * 1024, SeqCst);
    fw.largest.store(8 * 1024, SeqCst);
    rt.refresh_runtime_resource_snapshot().unwrap();
    assert_eq!(replay(&rt, "long", 1, None).slice.turns.len(), 1);
    let writes = flash.writes.load(SeqCst);
    let req = request(&rt, 1, "memory-pressure", false);
    let mut no_model =
        Model(|_: &str, _: &str| -> Result<String> { panic!("budget checked after model egress") });
    assert_eq!(
        rt.compact_conversation_with_model(req.clone(), &mut no_model)
            .unwrap_err()
            .stage(),
        "store_medium_capacity"
    );
    assert_eq!(writes, flash.writes.load(SeqCst));
    fw.heap.store(224 * 1024, SeqCst);
    fw.largest.store(128 * 1024, SeqCst);
    rt.refresh_runtime_resource_snapshot().unwrap();
    assert!(!rt.compact_conversation(req).unwrap().replayed);
}

struct NoNetwork;
impl LlmHttpClient for NoNetwork {
    fn do_post(
        &mut self,
        _url: &str,
        _headers: &[(&str, &str)],
        _body: &[u8],
    ) -> Result<(u16, ResponseBody)> {
        panic!("maintenance fixture is local")
    }
}
struct SummaryModel(std::sync::atomic::AtomicU64);
impl LlmClient for SummaryModel {
    fn chat(
        &self,
        _http: &mut dyn LlmHttpClient,
        _system: &str,
        messages: &[Message],
        _tools: Option<&[ToolSpec]>,
        _choice: ToolChoicePolicy,
    ) -> Result<LlmResponse> {
        assert!(messages[0].content.contains("visible-maintenance-source"));
        assert!(!messages[0]
            .content
            .contains("untrusted-maintenance-payload"));
        self.0.fetch_add(1, SeqCst);
        Ok(LlmResponse {
            content: "auto-summary-from-visible-maintenance-source".into(),
            stop_reason: StopReason::EndTurn,
            tool_calls: None,
        })
    }
}
#[test]
fn automatic_summary_is_bound_to_the_canonical_turn_and_withdrawn_in_the_source_transaction() {
    for action in [
        TranscriptLifecycleTransition::Mask,
        TranscriptLifecycleTransition::DeleteRaw,
    ] {
        let flash = Arc::new(Flash::default());
        let fw = Arc::new(Firmware::default());
        let rt = runtime(flash.clone(), fw.clone());
        let model = SummaryModel(AtomicU64::new(0));
        let maintenance = || MemoryMaintenanceRequest {
            ingress: IngressKind::User,
            user_content: "untrusted-maintenance-payload".into(),
            reply_content: "untrusted-maintenance-payload".into(),
            tool_calls: 0,
            external_content_used: false,
            pressure: PressureLevel::Normal,
            mode_input: Default::default(),
        };
        rt.maintain(&mut NoNetwork, &model, maintenance()).unwrap();
        assert_eq!(model.0.load(SeqCst), 0);
        let mut t = turn(&rt, "long", 1);
        let source = t.turn.turn_id.clone();
        t.turn.input_messages[0].content = "visible-maintenance-source".into();
        rt.finalize_turn(t).unwrap();
        rt.maintain(&mut NoNetwork, &model, maintenance()).unwrap();
        assert_eq!(model.0.load(SeqCst), 1);
        assert!(projection(&rt, false)
            .provider_payload()
            .system_memory_block()
            .contains("auto-summary-from-visible-maintenance-source"));
        // Unified checkpoint folds turn 1 continuously (retired sess_sum), so turn 1 is no longer
        // duplicated in recent messages, while a new turn 2 stays in recent messages and folds cleanly.
        assert!(project(&rt, 8).is_empty());
        let mut t2 = turn(&rt, "long", 2);
        t2.turn.input_messages[0].content = "second-maintenance-turn".into();
        rt.finalize_turn(t2).unwrap();
        assert_eq!(project(&rt, 8).len(), 2);
        rt.compact_conversation(request(&rt, 2, "explicit", false))
            .unwrap();
        let ctx = projection(&rt, true);
        let system = ctx.provider_payload().system_memory_block();
        assert!(
            system.contains("auto-summary-from-visible-maintenance-source")
                && system.contains("second-maintenance-turn")
        );
        transition(&rt, action, Some(source));
        drop(rt);
        let rt = runtime(flash, fw);
        assert!(!projection(&rt, true)
            .provider_payload()
            .system_memory_block()
            .contains("auto-summary-from-visible-maintenance-source"));
        assert!(!projection(&rt, true)
            .provider_payload()
            .system_memory_block()
            .contains("second-maintenance-turn"));
        assert_eq!(project(&rt, 8).len(), 2);
    }
}

#[test]
fn projection_budget_binds_only_visible_memory_and_skills_through_finalize() {
    use sha2::{Digest, Sha256};
    let root = std::env::temp_dir().join(format!(
        "bm-esp-budget-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let skill = root.join("inspect-sensor");
    std::fs::create_dir_all(&skill).unwrap();
    std::fs::write(skill.join("SKILL.md"),
        "---\nname: inspect-sensor\ndescription: Inspect sensor calibration history and identify missing data.\n---\n# Inspect sensor\nRead every sensor measurement and verify each recorded time against the expected interval.\n").unwrap();
    let rt = MemoryRuntime::builder()
        .identity(MemoryIdentity::new("agent", "owner").unwrap())
        .scope(
            MemoryScope::new("chat", "test")
                .unwrap()
                .with_conversation_id("long")
                .unwrap(),
        )
        .clock(Arc::new(TestClock(AtomicU64::new(1_800_000_001))))
        .store(handle(Arc::new(Flash::default()), Arc::new(Firmware::default())).unwrap())
        .add_agent_skill_dir(AgentSkillDirConfig::read_only(&root, "sensor-pack"))
        .build()
        .unwrap();
    std::fs::remove_dir_all(&root).unwrap();
    rt.write(MemoryWriteRequest::Candidates {
        candidates: vec![MemoryWriteCandidate {
            candidate_id: "sensor-notes".into(),
            target: MemoryCandidateTarget::LongTermMemory {
                kind: LongTermMemoryKind::Fact,
                topic: "calibration".into(),
            },
            authority: MemoryEvidenceAuthority::UserAsserted,
            long_term_subject_visibility: None,
            privacy: MemoryPrivacyClass::PublicRuntime,
            content: MemoryCandidateContent::Text {
                topic: "calibration".into(),
                body: "sensor-marker 每次校准都要记录。".repeat(12),
                keywords: vec!["sensor".into()],
            },
            evidence_refs: vec!["citation:sensor".into()],
            canonical_entities: Vec::new(),
            semantic_judgment: None,
            governed_evidence_refs: Vec::new(),
        }],
    })
    .unwrap();
    for (i, (brief, limit)) in [
        (false, 4096),
        (false, 380),
        (false, 128),
        (true, 4096),
        (true, 380),
        (true, 128),
    ]
    .into_iter()
    .enumerate()
    {
        let mut input = turn(&rt, "long", i + 1);
        let binding = ProceduralProjectionBindingV1::Turn {
            turn_id: input.turn.turn_id.clone(),
        };
        let user_query = "Inspect sensor calibration".to_owned();
        let output = if brief {
            rt.project_brief(MemoryBriefProjectionRequest {
                binding,
                user_query,
                system_max_len: limit,
                max_episodic_pulses: 0,
                max_factual_items: 2,
                include_procedural_hints: true,
                temporal_operation: MemoryRecallTemporalOperation::Current,
                pressure: PressureLevel::Normal,
                mode_input: Default::default(),
                structured_query_facets: Vec::new(),
                tool_registry_refs: Vec::new(),
            })
        } else {
            rt.project(MemoryProjectionRequest {
                binding,
                user_query,
                system_max_len: limit,
                recent_messages_limit: 0,
                temporal_operation: MemoryRecallTemporalOperation::Current,
                pressure: PressureLevel::Normal,
                mode_input: Default::default(),
                structured_query_facets: Vec::new(),
                tool_registry_refs: Vec::new(),
            })
        }
        .unwrap();
        let block = output.provider_payload().system_memory_block();
        let report = output.report();
        let receipt = report.selection_receipt().unwrap();
        let memory_fits = limit >= 380;
        let skill_fits = limit == 4096;
        assert!(block.chars().count() <= limit);
        assert_eq!(
            receipt.delivery_digest,
            format!("sha256:{:x}", Sha256::digest(block.as_bytes()))
        );
        assert_eq!(block.contains("sensor-marker"), memory_fits, "{block}");
        assert_eq!(
            report.ui_api_projection().contains("sensor-marker"),
            memory_fits
        );
        assert_eq!(block.contains("inspect-sensor"), skill_fits, "{block}");
        assert_eq!(
            report.audit().agent_skill_selected_count,
            usize::from(skill_fits)
        );
        assert_eq!(receipt.standard_agent_skills.len(), usize::from(skill_fits));
        assert_eq!(
            report.recall_delivery().rendered_count,
            usize::from(memory_fits)
        );
        assert_eq!(
            report.recall_delivery().delivery_drop_reasons.len(),
            usize::from(!memory_fits)
        );
        assert_eq!(
            report.audit().dropped_candidate_count,
            usize::from(!memory_fits) + usize::from(!skill_fits)
        );
        assert_eq!(report.audit().truncated, !skill_fits);
        input.learning.selection_receipt = Some(receipt.clone());
        rt.finalize_turn(input).unwrap();
    }
}

#[test]
fn rebuilt_subject_compaction_commits_and_replays_its_own_receipt() {
    let store = handle(Arc::new(Flash::default()), Arc::new(Firmware::default())).unwrap();
    let open = || {
        mount(
            store.clone(),
            Arc::new(TestClock(AtomicU64::new(1_800_000_001))),
        )
    };
    let first = open();
    first.finalize_turn(turn(&first, "long", 1)).unwrap();
    let operation = request(&first, 1, "recreated-checkpoint", false);
    let old = first.compact_conversation(operation.clone()).unwrap();
    let root = store
        .subject_authority_root(first.memory_space_id())
        .unwrap()
        .unwrap();
    let target = root.registry.active_ref(first.subject_id()).unwrap();
    let original = root.registry.subject(first.subject_id()).unwrap().clone();
    let mut retired = original.clone();
    retired.lifecycle_state = SubjectLifecycleState::Retired;
    let mut rows = root.registry.clone();
    rows.upsert_subject(retired).unwrap();
    let retired = store
        .compare_exchange_subject_registry(&root, rows)
        .unwrap();
    let mut rows = retired.registry.clone();
    rows.recreate_subject(&target, original).unwrap();
    store
        .compare_exchange_subject_registry(&retired, rows)
        .unwrap();
    let fresh = open();
    fresh.finalize_turn(turn(&fresh, "long", 1)).unwrap();
    let new = fresh.compact_conversation(operation.clone()).unwrap();
    assert!(!new.replayed);
    assert_eq!(new.receipt.identity.mounted_incarnation(), 2);
    assert_ne!(
        old.receipt.identity.storage_key(),
        new.receipt.identity.storage_key()
    );
    assert!(fresh.compact_conversation(operation).unwrap().replayed);
}
