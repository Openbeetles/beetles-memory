#![cfg(all(feature = "sqlite-store", feature = "nonproduction-replay-harness"))]

mod support;

use bm_core::memory::{
    GovernedMemoryOwnerPlane, GovernedMemoryOwnerRef, GovernedOwnerRevisionRef,
    ProceduralFeedbackIdentityV1, ProceduralFeedbackJobRefV2, ProceduralFeedbackJobStatusV1,
    ProceduralFeedbackJobV2, ProceduralFeedbackScopeIndexV2, ProceduralLearningWorkV1,
    ProceduralReconciliationTriggerV1, ProceduralReconciliationWorkV1, ProceduralSourcePostImageV1,
    ProceduralSourceTransitionV1, ProceduralSubjectValidityRootV1,
    MAX_PROCEDURAL_FEEDBACK_RECENT_TERMINAL_JOBS, MAX_PROCEDURAL_SUBJECT_SCOPES,
};
use bm_core::skills::{AgentToolExperienceHeadStateV3, AgentToolExperienceOwnerHeadV3};
use bm_sdk::nonproduction_replay_harness::StoreSnapshot;
use bm_sdk::*;
use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};

const METHOD: &str = "1. Inspect the archive manifest and validate target paths\n2. Unpack archive into the selected workspace\n3. Verify extracted files against the manifest";

struct Clock(AtomicU64);
impl MemoryClock for Clock {
    fn now_secs(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}

struct NoProvider;
impl GovernanceExecutionPort for NoProvider {
    fn execute(
        &mut self,
        _: &AuthorizedGovernanceEnvelope,
        _: &ImmutableGovernanceExecutionBinding,
        _: &GovernanceEgressAuthority,
        _: &mut dyn GovernanceExecutionOperation,
    ) -> std::result::Result<(), GovernanceExecutionPortFailure> {
        panic!("deterministic procedural learning must not invoke a Provider")
    }
}

fn test_directory(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "bm-w03b-window-rotation-{tag}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn registry() -> AgentToolRegistrySnapshot {
    AgentToolRegistrySnapshot::compact(
        "window-rotation-tools",
        "host",
        vec![
            AgentToolDescriptor::compact("archive.filler", "Filler tool", "schema-filler-v1"),
            AgentToolDescriptor::compact("archive.unpack", "Unpack archive", "schema-archive-v1"),
        ],
        1_800_000_000,
    )
}

struct Harness {
    memory: Arc<MemoryRuntime>,
    governor: MemoryRuntime,
    clock: Arc<Clock>,
    capability: MemoryProceduralSubmissionCapability,
    producer_spec: ProceduralProducerSpecV1,
}

impl Harness {
    fn new(store: MemoryStoreHandle, clock: Arc<Clock>) -> Self {
        let tools = registry();
        let memory = MemoryRuntime::builder()
            .identity(MemoryIdentity::new("window-agent", "window-owner").unwrap())
            .scope(MemoryScope::new("sdk.direct", "window-chat").unwrap())
            .store(store.clone())
            .clock(clock.clone())
            .capability_policy(MemoryCapabilityPolicy::strict_profile())
            .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
            .agent_tool_registry(tools.clone())
            .build()
            .unwrap();
        let mut scoped = memory.scoped_runtime().clone();
        scoped.actor_subject_id = memory
            .subject_registry()
            .system_governor()
            .unwrap()
            .subject_id
            .clone();
        let governor = MemoryRuntime::builder()
            .identity(memory.config().identity.clone())
            .scope(memory.config().scope.clone())
            .subject_registry(memory.subject_registry().clone())
            .subject_relationship_graph(memory.subject_relationship_graph().clone())
            .scoped_runtime(scoped)
            .store(store)
            .clock(clock.clone())
            .capability_policy(MemoryCapabilityPolicy::strict_profile())
            .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
            .agent_tool_registry(tools.clone())
            .build()
            .unwrap();
        let spec = Self::make_spec(&memory, &tools, "primary-executor");
        let registered = governor
            .control_procedural_producer(MemoryProceduralProducerControlRequest {
                operation_id: "register-primary-executor".into(),
                expected_revision: None,
                state: ProceduralProducerStateV1::Active,
                spec: spec.clone(),
            })
            .unwrap();
        let capability = governor
            .procedural_submission_capability(&registered.binding.revision_ref().unwrap())
            .unwrap();
        Self {
            memory: Arc::new(memory),
            governor,
            clock,
            capability,
            producer_spec: spec,
        }
    }

    fn reopen(store: MemoryStoreHandle, clock: Arc<Clock>) -> Self {
        let tools = registry();
        let memory = MemoryRuntime::builder()
            .identity(MemoryIdentity::new("window-agent", "window-owner").unwrap())
            .scope(MemoryScope::new("sdk.direct", "window-chat").unwrap())
            .store(store.clone())
            .clock(clock.clone())
            .capability_policy(MemoryCapabilityPolicy::strict_profile())
            .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
            .agent_tool_registry(tools.clone())
            .build()
            .unwrap();
        let mut scoped = memory.scoped_runtime().clone();
        scoped.actor_subject_id = memory
            .subject_registry()
            .system_governor()
            .unwrap()
            .subject_id
            .clone();
        let governor = MemoryRuntime::builder()
            .identity(memory.config().identity.clone())
            .scope(memory.config().scope.clone())
            .subject_registry(memory.subject_registry().clone())
            .subject_relationship_graph(memory.subject_relationship_graph().clone())
            .scoped_runtime(scoped)
            .store(store)
            .clock(clock.clone())
            .capability_policy(MemoryCapabilityPolicy::strict_profile())
            .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
            .agent_tool_registry(tools.clone())
            .build()
            .unwrap();
        let existing = governor
            .read_procedural_producer("primary-executor")
            .unwrap()
            .expect("existing primary producer");
        let capability = governor
            .procedural_submission_capability(&existing.binding.revision_ref().unwrap())
            .unwrap();
        Self {
            memory: Arc::new(memory),
            governor,
            clock,
            capability,
            producer_spec: existing.binding.spec,
        }
    }

    fn make_spec(
        memory: &MemoryRuntime,
        tools: &AgentToolRegistrySnapshot,
        binding_id: &str,
    ) -> ProceduralProducerSpecV1 {
        ProceduralProducerSpecV1 {
            method_evaluators: vec![MethodTaskEvaluatorV1 {
                id: "archive-manifest-verifier".into(),
                revision: 1,
            }],
            binding_id: binding_id.into(),
            scope: ProceduralProducerScopeV1 {
                memory_space_id: memory.memory_space_id().into(),
                mounted_subject_id: memory.subject_id().into(),
                channel_id: memory.config().scope.channel.clone(),
                chat_id: memory.config().scope.chat_id.clone(),
            },
            principal: ProceduralProducerPrincipalV1::LocalCapability {
                capability_id: "host-executor".into(),
            },
            source_authority: ProceduralProducerSourceAuthorityV1::RuntimeObservation,
            claims: ProceduralProducerClaimsV1 {
                method_learning_materials: false,
                method_adoptions: true,
                method_task_evaluations: true,
                execution_facts: true,
                method_declarations: true,
                usage_feedback: true,
                source_classifications: vec![
                    ProceduralSourceSensitivity::NonPrivate,
                    ProceduralSourceSensitivity::Private,
                    ProceduralSourceSensitivity::Unknown,
                ],
            },
            tools: tools
                .tools
                .iter()
                .map(|tool| ProceduralProducerToolV1 {
                    registry_ref: tools.registry_ref(),
                    tool_id: tool.tool_id.clone(),
                    schema_fingerprint: tool.schema_fingerprint.clone(),
                })
                .collect(),
            source_config_ref: format!("synthetic-{binding_id}"),
        }
    }

    fn register_extra_producer(
        &self,
        binding_id: &str,
    ) -> (
        MemoryProceduralSubmissionCapability,
        ProceduralProducerSpecV1,
        ProceduralProducerRevisionRefV1,
    ) {
        let mut spec = self.producer_spec.clone();
        spec.binding_id = binding_id.into();
        spec.source_config_ref = format!("synthetic-{binding_id}");
        let registered = self
            .governor
            .control_procedural_producer(MemoryProceduralProducerControlRequest {
                operation_id: format!("register-{binding_id}"),
                expected_revision: None,
                state: ProceduralProducerStateV1::Active,
                spec: spec.clone(),
            })
            .unwrap();
        let rev = registered.binding.revision_ref().unwrap();
        let cap = self
            .governor
            .procedural_submission_capability(&rev)
            .unwrap();
        (cap, spec, rev)
    }

    fn base_request(&self, turn_id: &str, with_method_decl: bool) -> MemoryTurnFinalizeRequest {
        let now = self.clock.now_secs();
        let facts = ["first-call", "second-call"]
            .into_iter()
            .map(|call| ToolExecutionFactV1 {
                observation_id: format!("{turn_id}-{call}-obs"),
                call_id: format!("{turn_id}-{call}"),
                outcome: ToolExecutionOutcome::Succeeded,
                source_sensitivity: ProceduralSourceSensitivity::NonPrivate,
                started_at: Some(now),
                completed_at: Some(now),
            })
            .collect::<Vec<_>>();
        let canonical_observations = facts
            .iter()
            .map(|obs| ToolObservationDigest {
                observation_id: obs.observation_id.clone(),
                call_id: obs.call_id.clone(),
                tool_name: "archive.unpack".into(),
                summary: "Synthetic execution".into(),
                external_content: false,
            })
            .collect();
        let method_evidence = if with_method_decl {
            vec![ToolMethodEvidenceV1 {
                method_id: format!("method-{turn_id}"),
                task_signature: "unpack archive".into(),
                body: METHOD.into(),
                execution_refs: facts.iter().map(|f| f.observation_id.clone()).collect(),
                source_sensitivity: ProceduralSourceSensitivity::NonPrivate,
                external_content: false,
            }]
        } else {
            Vec::new()
        };
        MemoryTurnFinalizeRequest {
            turn: CanonicalTurnDelta {
                turn_id: turn_id.into(),
                conversation: ConversationScope {
                    channel: "sdk.direct".into(),
                    chat_id: self.memory.scope().chat_id.clone(),
                    conversation_id: Some(self.memory.scope().chat_id.clone()),
                },
                subject: self.memory.subject_id().into(),
                delivery_status: MemoryTurnDeliveryStatus::Delivered,
                source: MemoryTurnSource {
                    ingress: IngressKind::User,
                    channel: "sdk.direct".into(),
                    provider: None,
                    protocol: MemoryTurnProtocol::Native,
                    endpoint: None,
                    model_alias: None,
                    model_resolved: None,
                    request_id: None,
                    client_conversation_hint: None,
                },
                actor: None,
                input_messages: vec![TranscriptInputMessage::user("unpack archive")],
                assistant_messages: vec![bm_sdk::TranscriptAssistantMessage::complete(
                    TranscriptInputMessage::assistant("Archive verified"),
                )],
                tool_observations: canonical_observations,
                external_content_used: false,
                candidate_ids: Vec::new(),
            },
            learning: PostTurnLearningInputV3 {
                tool_call_count: 2,
                agent_tool_feedback: vec![AgentToolUsageFeedbackV3 {
                    registry_ref: self.memory.agent_tool_registries()[0].registry_ref(),
                    tool_id: "archive.unpack".into(),
                    schema_fingerprint: "schema-archive-v1".into(),
                    method_evidence,
                    execution_facts: facts,
                }],
                ..PostTurnLearningInputV3::empty()
            },
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
        }
    }

    fn filler_request(&self, turn_id: &str) -> MemoryTurnFinalizeRequest {
        let now = self.clock.now_secs();
        let obs_id = format!("{turn_id}-filler-obs");
        let call_id = format!("{turn_id}-filler-call");
        let fact = ToolExecutionFactV1 {
            observation_id: obs_id.clone(),
            call_id: call_id.clone(),
            outcome: ToolExecutionOutcome::Succeeded,
            source_sensitivity: ProceduralSourceSensitivity::NonPrivate,
            started_at: Some(now),
            completed_at: Some(now),
        };
        MemoryTurnFinalizeRequest {
            turn: CanonicalTurnDelta {
                turn_id: turn_id.into(),
                conversation: ConversationScope {
                    channel: "sdk.direct".into(),
                    chat_id: self.memory.scope().chat_id.clone(),
                    conversation_id: Some(self.memory.scope().chat_id.clone()),
                },
                subject: self.memory.subject_id().into(),
                delivery_status: MemoryTurnDeliveryStatus::Delivered,
                source: MemoryTurnSource {
                    ingress: IngressKind::User,
                    channel: "sdk.direct".into(),
                    provider: None,
                    protocol: MemoryTurnProtocol::Native,
                    endpoint: None,
                    model_alias: None,
                    model_resolved: None,
                    request_id: None,
                    client_conversation_hint: None,
                },
                actor: None,
                input_messages: vec![TranscriptInputMessage::user("run filler")],
                assistant_messages: vec![bm_sdk::TranscriptAssistantMessage::complete(
                    TranscriptInputMessage::assistant("Filler done"),
                )],
                tool_observations: vec![ToolObservationDigest {
                    observation_id: obs_id,
                    call_id,
                    tool_name: "archive.filler".into(),
                    summary: "Synthetic filler execution".into(),
                    external_content: false,
                }],
                external_content_used: false,
                candidate_ids: Vec::new(),
            },
            learning: PostTurnLearningInputV3 {
                tool_call_count: 1,
                agent_tool_feedback: vec![AgentToolUsageFeedbackV3 {
                    registry_ref: self.memory.agent_tool_registries()[0].registry_ref(),
                    tool_id: "archive.filler".into(),
                    schema_fingerprint: "schema-filler-v1".into(),
                    method_evidence: Vec::new(),
                    execution_facts: vec![fact],
                }],
                ..PostTurnLearningInputV3::empty()
            },
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
        }
    }

    fn project(&self, turn_id: &str) -> MemoryProjectionOutput {
        self.memory
            .project(MemoryProjectionRequest {
                binding: ProceduralProjectionBindingV1::Turn {
                    turn_id: turn_id.into(),
                },
                temporal_operation: MemoryRecallTemporalOperation::Current,
                user_query: "unpack archive".into(),
                system_max_len: 16_384,
                recent_messages_limit: 4,
                pressure: PressureLevel::Normal,
                mode_input: RuntimeLifecycleModeInput::default(),
                structured_query_facets: Vec::new(),
                tool_registry_refs: vec![self.memory.agent_tool_registries()[0].registry_ref()],
            })
            .unwrap()
    }

    fn task_request(
        &self,
        turn_id: &str,
        outcome: MethodTaskOutcomeV1,
    ) -> MemoryTurnFinalizeRequest {
        let mut input = self.base_request(turn_id, true);
        let candidates = self
            .memory
            .discover_method_trials(MemoryMethodTrialRequest {
                tool: ProceduralProducerToolV1 {
                    registry_ref: self.memory.agent_tool_registries()[0].registry_ref(),
                    tool_id: "archive.unpack".into(),
                    schema_fingerprint: "schema-archive-v1".into(),
                },
                max_candidates: 8,
            })
            .unwrap();
        let method = match candidates
            .candidates
            .into_iter()
            .find(|candidate| candidate.procedure == METHOD)
        {
            Some(candidate) => candidate.method,
            None => {
                let projected = self.project(turn_id);
                let receipt = projected
                    .report()
                    .selection_receipt()
                    .expect("active method selection");
                let selected = receipt
                    .agent_tool_experiences
                    .iter()
                    .find(|selection| selection.tool_id == "archive.unpack")
                    .expect("exact active method");
                let method = MethodContentRefV1::from_selection(receipt, selected).unwrap();
                input.learning.selection_receipt = Some(receipt.clone());
                method
            }
        };
        let observations = input.learning.agent_tool_feedback[0]
            .execution_facts
            .iter()
            .map(|fact| fact.observation_id.clone())
            .collect::<Vec<_>>();
        input
            .learning
            .method_adoptions
            .push(MethodAdoptionEvidenceV1 {
                method: method.clone(),
                task_id: turn_id.into(),
                adoption: MethodAdoptionStatusV1::Adopted,
                observation_refs: observations.clone(),
            });
        input
            .learning
            .method_task_evaluations
            .push(MethodTaskEvaluationV1 {
                method,
                task_id: turn_id.into(),
                task_root_id: format!("archive-task-root-{turn_id}"),
                independence_group: format!("archive-independent-scenario-{turn_id}"),
                evaluator_id: "archive-manifest-verifier".into(),
                evaluator_revision: 1,
                outcome,
                observation_refs: observations,
            });
        input
    }

    fn complete_with(
        &self,
        cap: &MemoryProceduralSubmissionCapability,
        input: MemoryTurnFinalizeRequest,
    ) -> String {
        self.memory.refresh_runtime_resource_snapshot().unwrap();
        let finalized = self
            .memory
            .finalize_turn_with_procedural_evidence(cap, input)
            .unwrap();
        let expected_job = finalized.procedural_learning.job_id.unwrap();
        let outcome = *MemoryLearningEngine::attach(self.memory.clone())
            .unwrap()
            .run_due_cycle(
                MemoryLearningCycleRequest {
                    lease_owner: "window-worker".into(),
                    lease_duration_secs: 60,
                },
                &mut NoProvider,
            )
            .unwrap()
            .outcome;
        match outcome {
            MemoryLearningCycleOutcome::ProceduralCompleted(report) => {
                assert_eq!(report.job.job_id, expected_job);
            }
            other => panic!("expected procedural completion, got {other:?}"),
        }
        self.clock.0.fetch_add(1, Ordering::SeqCst);
        expected_job
    }

    fn complete(&self, input: MemoryTurnFinalizeRequest) -> String {
        self.complete_with(&self.capability, input)
    }

    fn reconcile(&self) -> ProceduralFeedbackJobV2 {
        self.memory.refresh_runtime_resource_snapshot().unwrap();
        let engine = MemoryLearningEngine::attach(self.memory.clone()).unwrap();
        for _ in 0..16 {
            self.memory.refresh_runtime_resource_snapshot().unwrap();
            match *engine
                .run_due_cycle(
                    MemoryLearningCycleRequest {
                        lease_owner: "reconcile-worker".into(),
                        lease_duration_secs: 60,
                    },
                    &mut NoProvider,
                )
                .unwrap()
                .outcome
            {
                MemoryLearningCycleOutcome::ProceduralReconciliation(report) => {
                    if report.completed {
                        self.clock.0.fetch_add(1, Ordering::SeqCst);
                        return report.job;
                    }
                }
                MemoryLearningCycleOutcome::Blocked(report) => {
                    assert_eq!(report.reason, "governance_execution_binding_unavailable");
                }
                other => panic!("expected reconciliation completion, got {other:?}"),
            }
        }
        panic!("reconciliation did not complete within 16 cycles");
    }

    fn transition_turn(
        &self,
        turn_id: &str,
        transition: TranscriptLifecycleTransition,
    ) -> Result<()> {
        self.memory.refresh_runtime_resource_snapshot().unwrap();
        self.memory
            .request_transcript_lifecycle(MemoryTranscriptLifecycleRequest {
                memory_space_id: self.memory.memory_space_id().into(),
                channel_id: "sdk.direct".into(),
                conversation_id: "window-chat".into(),
                turn_id: Some(turn_id.into()),
                transition,
                reason: "w0-3b window rotation test".into(),
            })
            .map(|_| ())
    }

    fn submit_runtime_skill_usage(&self, turn_id: &str) -> String {
        let projection = self.project(turn_id);
        let receipt = projection.report().selection_receipt().unwrap().clone();
        let selected = receipt
            .runtime_skills
            .first()
            .expect("promoted runtime skill must project")
            .clone();
        let mut input = self.base_request(turn_id, false);
        input.turn.tool_observations.clear();
        input.learning = PostTurnLearningInputV3 {
            selection_receipt: Some(receipt),
            runtime_skill_feedback: vec![RuntimeSkillUsageFeedbackV1 {
                locator: selected.locator,
                selected_content_digest: selected.content_digest,
                outcome: ProceduralExecutionOutcomeV1::Succeeded,
                observation_ref: turn_id.into(),
            }],
            ..PostTurnLearningInputV3::empty()
        };
        self.complete(input)
    }
}

fn rotate_feedback_window_past_256(
    snapshot: &mut StoreSnapshot,
    base_created_at: u64,
    count: usize,
) {
    let (idx_key, idx_val) = snapshot
        .json
        .get("procedural_feedback_scope_indexes")
        .and_then(|docs| docs.iter().next())
        .expect("procedural scope index must exist");
    let idx_key = idx_key.clone();
    let mut index: ProceduralFeedbackScopeIndexV2 =
        serde_json::from_value(idx_val.clone()).unwrap();

    let mut new_jobs = Vec::with_capacity(count);
    for i in 0..count {
        let created_at = base_created_at + i as u64;
        let identity = ProceduralFeedbackIdentityV1::new(
            &index.memory_space_id,
            &index.mounted_subject_id,
            &index.channel_id,
            &index.chat_id,
            &index.chat_id,
            &format!("rotated-fb-{i:04}"),
        )
        .unwrap();
        let mut job = ProceduralFeedbackJobV2::pending(
            identity,
            10_000 + i as u64,
            format!("sha256:{:064x}", 0x1000 + i),
            format!("sha256:{:064x}", 0x2000 + i),
            1,
            3,
            created_at,
        )
        .unwrap();
        job.status = ProceduralFeedbackJobStatusV1::Cancelled;
        job.state_revision = 2;
        job.next_attempt_at = None;
        job.updated_at = created_at;
        job.terminal_at = Some(created_at);
        job.validate().unwrap();

        index
            .recent_terminal_jobs
            .push(ProceduralFeedbackJobRefV2::from_job(&job));
        new_jobs.push((job.job_id.clone(), serde_json::to_value(job).unwrap()));
    }
    index.recent_terminal_jobs.sort_by(|left, right| {
        left.created_at
            .cmp(&right.created_at)
            .then_with(|| left.job_id.cmp(&right.job_id))
    });
    if index.recent_terminal_jobs.len() > MAX_PROCEDURAL_FEEDBACK_RECENT_TERMINAL_JOBS {
        let excess =
            index.recent_terminal_jobs.len() - MAX_PROCEDURAL_FEEDBACK_RECENT_TERMINAL_JOBS;
        index.recent_terminal_jobs.drain(..excess);
    }
    index.index_revision += 1;
    index.updated_at = base_created_at + count as u64;
    index.validate().unwrap();
    snapshot
        .json
        .entry("procedural_feedback_scope_indexes".into())
        .or_default()
        .insert(idx_key, serde_json::to_value(index).unwrap());
    snapshot
        .json
        .entry("procedural_feedback_jobs".into())
        .or_default()
        .extend(new_jobs);
}

fn rotate_reconciliation_window_past_256(
    snapshot: &mut StoreSnapshot,
    base_ts: u64,
    target_pending_epoch: u64,
) {
    let (root_key, root_val) = snapshot
        .json
        .get("procedural_subject_validity_roots")
        .and_then(|docs| docs.iter().next())
        .expect("subject validity root must exist");
    let root_key = root_key.clone();
    let mut root: ProceduralSubjectValidityRootV1 =
        serde_json::from_value(root_val.clone()).unwrap();
    let start_epoch = root.validity_epoch + 1;
    let mut new_jobs = Vec::new();
    for epoch in start_epoch..=target_pending_epoch {
        let ts = base_ts + epoch;
        let owner = GovernedMemoryOwnerRef::new(
            GovernedMemoryOwnerPlane::LongTerm,
            format!("rotated-source:{epoch}"),
        );
        let work = ProceduralReconciliationWorkV1 {
            scope: root.scope.clone(),
            target_epoch: epoch,
            trigger: ProceduralReconciliationTriggerV1::SourceChange {
                transaction_id: format!("sha256:{epoch:064x}"),
                operation: None,
                changes: vec![ProceduralSourceTransitionV1 {
                    owner_ref: owner.clone(),
                    before: ProceduralSourcePostImageV1::Present {
                        revision: GovernedOwnerRevisionRef::try_new(owner, 1).unwrap(),
                        content_digest: format!("sha256:{:064x}", 0x9000 + epoch),
                    },
                    after: ProceduralSourcePostImageV1::Deleted,
                }],
            },
        };
        root = root.begin(&work, MAX_PROCEDURAL_SUBJECT_SCOPES).unwrap();
        let mut job = ProceduralFeedbackJobV2::pending_work(
            ProceduralLearningWorkV1::Reconcile { source: work },
            5,
            ts,
        )
        .unwrap();
        if epoch < target_pending_epoch {
            job.status = ProceduralFeedbackJobStatusV1::Cancelled;
            job.state_revision = 2;
            job.next_attempt_at = None;
            job.updated_at = ts;
            job.terminal_at = Some(ts);
        }
        job.validate().unwrap();
        new_jobs.push((job.job_id.clone(), serde_json::to_value(job).unwrap()));
    }
    root.validate(MAX_PROCEDURAL_SUBJECT_SCOPES).unwrap();
    snapshot
        .json
        .entry("procedural_subject_validity_roots".into())
        .or_default()
        .insert(root_key, serde_json::to_value(root).unwrap());
    snapshot
        .json
        .entry("procedural_feedback_jobs".into())
        .or_default()
        .extend(new_jobs);
}

fn import_into_fresh_sqlite(
    dir: &PathBuf,
    name: &str,
    snapshot: &StoreSnapshot,
) -> (StoreBackendConfig, PathBuf, MemoryStoreHandle) {
    let db_path = dir.join(name);
    let config = StoreBackendConfig::sqlite(&db_path, support::host_test_profile()).unwrap();
    let store = support::open_memory_store(config.clone()).unwrap();
    store
        .initialize_subject_registry(
            SubjectRegistry::single_agent_default("window-owner", "window-agent").unwrap(),
        )
        .unwrap();
    store.import_replay_snapshot(snapshot).unwrap();
    (config, db_path, store)
}

fn read_scope_index(db_path: &PathBuf) -> ProceduralFeedbackScopeIndexV2 {
    let conn = rusqlite::Connection::open(db_path).unwrap();
    let raw: String = conn
        .query_row(
            "SELECT value_json FROM bm_kv WHERE namespace = 'procedural_feedback_scope_indexes' LIMIT 1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    serde_json::from_str(&raw).unwrap()
}

fn read_subject_root(db_path: &PathBuf) -> ProceduralSubjectValidityRootV1 {
    let conn = rusqlite::Connection::open(db_path).unwrap();
    let raw: String = conn
        .query_row(
            "SELECT value_json FROM bm_kv WHERE namespace = 'procedural_subject_validity_roots' LIMIT 1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    serde_json::from_str(&raw).unwrap()
}

fn read_experience_heads(db_path: &PathBuf) -> Vec<AgentToolExperienceOwnerHeadV3> {
    let conn = rusqlite::Connection::open(db_path).unwrap();
    let mut stmt = conn
        .prepare(
            "SELECT value_json FROM bm_kv WHERE namespace = 'agent_tool_experience_owner_heads'",
        )
        .unwrap();
    stmt.query_map([], |row| row.get::<_, String>(0))
        .unwrap()
        .map(|raw| serde_json::from_str(&raw.unwrap()).unwrap())
        .collect()
}

#[test]
fn branch_a_mask_delete_raw_mask_survives_260_window_rotation_via_tombstone_source_jobs() {
    let dir = test_directory("branch-a-mask-delete-mask");
    let seed_path = dir.join("seed.sqlite3");
    let seed_config = StoreBackendConfig::sqlite(&seed_path, support::host_test_profile()).unwrap();
    let seed_store = support::open_memory_store(seed_config).unwrap();
    let clock = Arc::new(Clock(AtomicU64::new(1_800_000_000)));
    let h = Harness::new(seed_store.clone(), clock.clone());

    let t1_job = h.complete(h.base_request("t1-decl", true));
    let t2a_job = h.complete(h.task_request("t2a-task", MethodTaskOutcomeV1::Passed));
    let t2b_job = h.complete(h.task_request("t2b-task", MethodTaskOutcomeV1::Passed));
    let t3_job = h.submit_runtime_skill_usage("t3-usage");

    // Mask(T1) tombstones the method head and seals all 3 source job locators.
    h.transition_turn("t1-decl", TranscriptLifecycleTransition::Mask)
        .unwrap();
    let method_head = read_experience_heads(&seed_path)
        .into_iter()
        .find(|head| {
            head.state == AgentToolExperienceHeadStateV3::Tombstoned
                && head.retained_revisions.len() >= 3
        })
        .expect("Mask(T1) must tombstone the derived method head");
    let captured_ids: Vec<&str> = method_head
        .tombstone_source_jobs
        .iter()
        .map(|r| match r {
            bm_core::skills::AgentToolExperienceSourceJobRefV1::Semantic { job_id }
            | bm_core::skills::AgentToolExperienceSourceJobRefV1::Procedural { job_id } => {
                job_id.as_str()
            }
        })
        .collect();
    assert!(captured_ids.contains(&t1_job.as_str()));
    assert!(captured_ids.contains(&t2a_job.as_str()));
    assert!(captured_ids.contains(&t2b_job.as_str()));

    // DeleteRaw(T2b) lawfully erases the promoted RuntimeSkill, then finish reconciliation.
    h.transition_turn("t2b-task", TranscriptLifecycleTransition::DeleteRaw)
        .unwrap();
    h.reconcile();

    // Rotate 260 terminal jobs into the scope index so T1/T2a/T2b/T3 leave the 256 window.
    let mut snapshot = seed_store.export_replay_snapshot().unwrap();
    rotate_feedback_window_past_256(&mut snapshot, clock.now_secs() + 100, 260);
    clock.0.store(clock.now_secs() + 500, Ordering::SeqCst);
    drop(h);
    drop(seed_store);

    let (rotated_config, rotated_path, rotated_store) =
        import_into_fresh_sqlite(&dir, "rotated.sqlite3", &snapshot);
    let index = read_scope_index(&rotated_path);
    assert_eq!(
        index.recent_terminal_jobs.len(),
        MAX_PROCEDURAL_FEEDBACK_RECENT_TERMINAL_JOBS
    );
    assert!(index
        .recent_terminal_jobs
        .iter()
        .all(|r| r.job_id != t1_job && r.job_id != t2b_job && r.job_id != t3_job));

    // Exercise live 256->257 rolling window rotation + live Mask(T3) O(1) tombstone check.
    let h_rot = Harness::reopen(rotated_store.clone(), clock.clone());
    h_rot.complete(h_rot.filler_request("live-rotation-turn"));
    h_rot
        .transition_turn("t3-usage", TranscriptLifecycleTransition::Mask)
        .expect("Mask(T3) after >260 rotation must resolve O(1) via tombstone_source_jobs");

    drop(h_rot);
    drop(rotated_store);
    let verified = MemoryStoreHandle::verify_sqlite(&rotated_config).unwrap();
    assert!(
        verified.is_valid(),
        "SQLite integrity check must pass after >260 rotation + Mask->DeleteRaw->Mask: {:?}",
        verified.findings
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn branch_a_mask_only_tombstone_rejects_tampered_runtime_skill_deletion() {
    let dir = test_directory("branch-a-tamper-reject");
    let db_path = dir.join("memory.sqlite3");
    let config = StoreBackendConfig::sqlite(&db_path, support::host_test_profile()).unwrap();
    let store = support::open_memory_store(config).unwrap();
    let clock = Arc::new(Clock(AtomicU64::new(1_800_000_000)));
    let h = Harness::new(store.clone(), clock);

    h.complete(h.base_request("t1-decl", true));
    h.complete(h.task_request("t2a-task", MethodTaskOutcomeV1::Passed));
    h.complete(h.task_request("t2b-task", MethodTaskOutcomeV1::Passed));
    h.submit_runtime_skill_usage("t3-usage");

    h.transition_turn("t1-decl", TranscriptLifecycleTransition::Mask)
        .unwrap();

    let conn = rusqlite::Connection::open(&db_path).unwrap();
    assert!(
        conn.execute(
            "DELETE FROM bm_kv WHERE namespace = 'runtime_skill_records'",
            []
        )
        .unwrap()
            > 0
    );
    assert!(
        conn.execute(
            "DELETE FROM bm_kv WHERE namespace = 'runtime_skill_scope_manifests'",
            []
        )
        .unwrap()
            > 0
    );
    drop(conn);

    let err = h
        .transition_turn("t3-usage", TranscriptLifecycleTransition::Mask)
        .expect_err("mask-only tombstone must never authorize tampered runtime skill deletion");
    assert_eq!(err.stage(), "procedural_runtime_skill_source_withdrawal");

    drop(h);
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn branch_a_delete_raw_creation_survives_260_window_rotation() {
    let dir = test_directory("branch-a-delete-raw-direct");
    let seed_path = dir.join("seed.sqlite3");
    let seed_config = StoreBackendConfig::sqlite(&seed_path, support::host_test_profile()).unwrap();
    let seed_store = support::open_memory_store(seed_config).unwrap();
    let clock = Arc::new(Clock(AtomicU64::new(1_800_000_000)));
    let h = Harness::new(seed_store.clone(), clock.clone());

    let t1_job = h.complete(h.base_request("t1-decl-direct", true));
    h.complete(h.task_request("t2a-direct", MethodTaskOutcomeV1::Passed));
    h.complete(h.task_request("t2b-direct", MethodTaskOutcomeV1::Passed));
    let t3_job = h.submit_runtime_skill_usage("t3-usage-direct");

    h.transition_turn("t1-decl-direct", TranscriptLifecycleTransition::DeleteRaw)
        .unwrap();
    h.reconcile();

    let mut snapshot = seed_store.export_replay_snapshot().unwrap();
    rotate_feedback_window_past_256(&mut snapshot, clock.now_secs() + 100, 260);
    clock.0.store(clock.now_secs() + 500, Ordering::SeqCst);
    drop(h);
    drop(seed_store);

    let (rotated_config, rotated_path, rotated_store) =
        import_into_fresh_sqlite(&dir, "rotated.sqlite3", &snapshot);
    let index = read_scope_index(&rotated_path);
    assert_eq!(
        index.recent_terminal_jobs.len(),
        MAX_PROCEDURAL_FEEDBACK_RECENT_TERMINAL_JOBS
    );
    assert!(index
        .recent_terminal_jobs
        .iter()
        .all(|r| r.job_id != t1_job && r.job_id != t3_job));

    let h_rot = Harness::reopen(rotated_store.clone(), clock);
    h_rot.complete(h_rot.filler_request("live-rotation-direct"));
    h_rot
        .transition_turn("t3-usage-direct", TranscriptLifecycleTransition::DeleteRaw)
        .expect("DeleteRaw(T3) after >260 rotation must resolve O(1) via tombstone_source_jobs");

    drop(h_rot);
    drop(rotated_store);
    let verified = MemoryStoreHandle::verify_sqlite(&rotated_config).unwrap();
    assert!(
        verified.is_valid(),
        "SQLite integrity check must pass after DeleteRaw(T1) -> >260 rotation -> DeleteRaw(T3): {:?}",
        verified.findings
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn branch_b_rolling_256_feedback_and_reconciliation_windows_preserve_withdrawn_task_proofs() {
    let dir = test_directory("branch-b-rolling-256");
    let seed_path = dir.join("seed.sqlite3");
    let seed_config = StoreBackendConfig::sqlite(&seed_path, support::host_test_profile()).unwrap();
    let seed_store = support::open_memory_store(seed_config).unwrap();
    let clock = Arc::new(Clock(AtomicU64::new(1_800_000_000)));
    let h = Harness::new(seed_store.clone(), clock.clone());

    let (revoke_cap, revoke_spec, revoke_rev) = h.register_extra_producer("producer-revoke");
    let (_churn_cap, mut churn_spec, churn_rev) = h.register_extra_producer("producer-churn");

    // Seed Candidate method + 1 passed task from producer-revoke (stays Candidate at rev 2).
    h.complete(h.base_request("decl-b", true));
    let revoked_task_job = h.complete_with(
        &revoke_cap,
        h.task_request("task-revoke-pass", MethodTaskOutcomeV1::Passed),
    );

    // Real Epoch 2: revoke producer-revoke -> produces withdrawn_task_refs containing task-revoke-pass.
    h.governor
        .control_procedural_producer(MemoryProceduralProducerControlRequest {
            operation_id: "revoke-producer-b".into(),
            expected_revision: Some(revoke_rev),
            state: ProceduralProducerStateV1::Revoked,
            spec: revoke_spec,
        })
        .unwrap();
    let epoch2_job = h.reconcile();
    let epoch2_checkpoint = epoch2_job.checkpoint.as_ref().expect("epoch 2 checkpoint");
    assert!(
        epoch2_checkpoint.verified_owners.iter().any(|proof| proof
            .withdrawn_task_refs
            .iter()
            .any(|task| task.source_job_id == revoked_task_job)),
        "epoch 2 reconciliation must produce withdrawn_task_refs containing task-revoke-pass"
    );

    // Real task at validity_epoch = 2 whose ledger consumes epoch 2's withdrawn_task_refs.
    let epoch2_consumer_job =
        h.complete(h.task_request("task-at-epoch2", MethodTaskOutcomeV1::Passed));
    {
        let conn = rusqlite::Connection::open(&seed_path).unwrap();
        let ledger_raw: String = conn
            .query_row(
                "SELECT value_json FROM bm_kv WHERE namespace = 'procedural_feedback_application_ledgers' AND key = ?1",
                [&epoch2_consumer_job],
                |row| row.get(0),
            )
            .unwrap();
        let ledger: bm_core::memory::ProceduralFeedbackApplicationLedgerV3 =
            serde_json::from_str(&ledger_raw).unwrap();
        assert_eq!(ledger.validity_epoch, 2);
        assert_eq!(
            ledger.validity_reconciliation_job_id.as_deref(),
            Some(epoch2_job.job_id.as_str())
        );
    }

    // Rotate both reconciliation window (epochs 3..=263, evicting Epoch 2 from retained_work)
    // and feedback window (260 cancelled feedback jobs) via real replay snapshot import.
    let mut snapshot = seed_store.export_replay_snapshot().unwrap();
    let base_ts = clock.now_secs() + 100;
    rotate_reconciliation_window_past_256(&mut snapshot, base_ts, 263);
    rotate_feedback_window_past_256(&mut snapshot, base_ts + 500, 260);
    clock.0.store(base_ts + 1000, Ordering::SeqCst);
    drop(h);
    drop(seed_store);

    let (rotated_config, rotated_path, rotated_store) =
        import_into_fresh_sqlite(&dir, "rotated.sqlite3", &snapshot);

    // Live completion of Epoch 263 + live Epoch 264 rotation + live feedback 256->257 rotation!
    let h_rot = Harness::reopen(rotated_store.clone(), clock.clone());
    h_rot.reconcile();

    h_rot.governor.refresh_runtime_resource_snapshot().unwrap();
    churn_spec.source_config_ref = "live-epoch-264-churn".into();
    h_rot
        .governor
        .control_procedural_producer(MemoryProceduralProducerControlRequest {
            operation_id: "live-epoch-264".into(),
            expected_revision: Some(churn_rev),
            state: ProceduralProducerStateV1::Active,
            spec: churn_spec,
        })
        .unwrap();
    h_rot.reconcile();

    h_rot.complete(h_rot.filler_request("live-feedback-rotation"));

    let root = read_subject_root(&rotated_path);
    assert_eq!(root.validity_epoch, 264);
    assert_eq!(
        root.retained_work.len(),
        MAX_PROCEDURAL_FEEDBACK_RECENT_TERMINAL_JOBS
    );
    assert!(
        root.is_rotated_reconciliation_epoch(2),
        "epoch 2 must be rotated outside retained_work (first_retained={})",
        root.first_retained_epoch()
    );
    let index = read_scope_index(&rotated_path);
    assert_eq!(
        index.recent_terminal_jobs.len(),
        MAX_PROCEDURAL_FEEDBACK_RECENT_TERMINAL_JOBS
    );

    // Reopen SQLite and verify full integrity (exercises validate_subject_learning_graph ->
    // method_predecessor_withdrawn_task_refs on task-at-epoch2 referencing rotated-out Epoch 2).
    drop(h_rot);
    drop(rotated_store);
    let verified = MemoryStoreHandle::verify_sqlite(&rotated_config).unwrap();
    assert!(
        verified.is_valid(),
        "SQLite reopen verification must pass after >260 feedback + >260 reconciliations: {:?}",
        verified.findings
    );

    // Run one more live learning job after reopen to prove forward progress.
    let reopened_store = support::open_memory_store(rotated_config.clone()).unwrap();
    let reopened = Harness::reopen(reopened_store.clone(), clock);
    reopened.complete(reopened.filler_request("post-reopen-turn"));
    drop(reopened);
    drop(reopened_store);

    let verified_after = MemoryStoreHandle::verify_sqlite(&rotated_config).unwrap();
    assert!(verified_after.is_valid());
    let _ = std::fs::remove_dir_all(&dir);
}
