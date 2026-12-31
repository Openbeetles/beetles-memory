#[path = "memory_learning_service_contract/attachment_lifecycle.rs"]
mod attachment_lifecycle;
#[cfg(not(target_os = "espidf"))]
#[path = "memory_learning_service_contract/sqlite_scheduling.rs"]
mod sqlite_scheduling;
mod support;

use std::sync::Arc;
#[cfg(feature = "nonproduction-replay-harness")]
use std::sync::Mutex;
use std::time::{Duration, Instant};

use bm_entry::{
    GovernanceBindingSource, GovernanceCredentialRequest, GovernanceCredentialResolver,
    GovernanceProviderBinding, MemoryLearningAttachmentStatusRequest, MemoryLearningService,
    MemoryLearningServiceStatusRequest, ResolvedGovernanceCredential,
};
use bm_sdk::{
    default_agent_subject_id, CanonicalTurnDelta, ConversationScope, MemoryIdentity, MemoryRuntime,
    MemoryScope, MemoryStoreHandle, MemoryTurnDeliveryStatus, MemoryTurnFinalizeRequest,
    MemoryTurnProtocol, MemoryTurnSource, PostTurnGovernanceJobStatusV2, PressureLevel,
    RuntimeLifecycleModeInput, StoreBackendConfig, SubjectDescriptor, SubjectRegistry,
    SubjectRelationshipGraph, SubjectScopedRuntime, TranscriptInputMessage,
};

struct NoBindingSource;

impl GovernanceBindingSource for NoBindingSource {
    fn current_binding(&self) -> bm_sdk::Result<Option<GovernanceProviderBinding>> {
        Ok(None)
    }

    fn with_current_binding(
        &self,
        operation: &mut dyn FnMut(Option<GovernanceProviderBinding>) -> bm_sdk::Result<()>,
    ) -> bm_sdk::Result<()> {
        operation(None)
    }
}

#[cfg(feature = "nonproduction-replay-harness")]
struct MutableBindingSource {
    binding: Mutex<GovernanceProviderBinding>,
}

#[cfg(feature = "nonproduction-replay-harness")]
impl MutableBindingSource {
    fn new() -> Self {
        Self {
            binding: Mutex::new(GovernanceProviderBinding {
                spec: bm_sdk::GovernanceBindingSpecV1 {
                    source_owner_id: "host-config".to_string(),
                    source_config_id: "primary-provider".to_string(),
                    source_revision: 1,
                    protocol: bm_entry::EntryGovernanceModelProtocol::OllamaNative,
                    endpoint: "http://127.0.0.1:11434".to_string(),
                    model_id: "synthetic-governance-model".to_string(),
                    credential_reference: None,
                    request_timeout_ms: 5_000,
                    max_input_tokens: 4_096,
                    max_output_tokens: 1_024,
                    provider_permission_generation: 1,
                },
            }),
        }
    }

    fn set_revision(&self, revision: u64) {
        self.binding
            .lock()
            .expect("binding source lock")
            .spec
            .source_revision = revision;
    }
}

#[cfg(feature = "nonproduction-replay-harness")]
impl GovernanceBindingSource for MutableBindingSource {
    fn current_binding(&self) -> bm_sdk::Result<Option<GovernanceProviderBinding>> {
        Ok(Some(
            self.binding.lock().expect("binding source lock").clone(),
        ))
    }

    fn with_current_binding(
        &self,
        operation: &mut dyn FnMut(Option<GovernanceProviderBinding>) -> bm_sdk::Result<()>,
    ) -> bm_sdk::Result<()> {
        let binding = self.binding.lock().expect("binding source lock");
        operation(Some(binding.clone()))
    }
}

#[cfg(feature = "nonproduction-replay-harness")]
struct BlockingBindingSource {
    inner: MutableBindingSource,
    block_next: std::sync::atomic::AtomicBool,
    entered: (Mutex<bool>, std::sync::Condvar),
    released: (Mutex<bool>, std::sync::Condvar),
}

#[cfg(feature = "nonproduction-replay-harness")]
impl BlockingBindingSource {
    fn new() -> Self {
        Self {
            inner: MutableBindingSource::new(),
            block_next: std::sync::atomic::AtomicBool::new(false),
            entered: (Mutex::new(false), std::sync::Condvar::new()),
            released: (Mutex::new(false), std::sync::Condvar::new()),
        }
    }

    fn block_next_install(&self, revision: u64) {
        self.inner.set_revision(revision);
        *self.entered.0.lock().expect("entered lock") = false;
        *self.released.0.lock().expect("released lock") = false;
        self.block_next
            .store(true, std::sync::atomic::Ordering::Release);
    }

    fn wait_until_install_is_blocked(&self) {
        let mut entered = self.entered.0.lock().expect("entered lock");
        while !*entered {
            entered = self.entered.1.wait(entered).expect("entered wait");
        }
    }

    fn release_install(&self) {
        *self.released.0.lock().expect("released lock") = true;
        self.released.1.notify_all();
    }
}

#[cfg(feature = "nonproduction-replay-harness")]
impl GovernanceBindingSource for BlockingBindingSource {
    fn current_binding(&self) -> bm_sdk::Result<Option<GovernanceProviderBinding>> {
        if self
            .block_next
            .swap(false, std::sync::atomic::Ordering::AcqRel)
        {
            *self.entered.0.lock().expect("entered lock") = true;
            self.entered.1.notify_all();
            let mut released = self.released.0.lock().expect("released lock");
            while !*released {
                released = self.released.1.wait(released).expect("released wait");
            }
        }
        self.inner.current_binding()
    }

    fn with_current_binding(
        &self,
        operation: &mut dyn FnMut(Option<GovernanceProviderBinding>) -> bm_sdk::Result<()>,
    ) -> bm_sdk::Result<()> {
        self.inner.with_current_binding(operation)
    }
}

struct UnusedCredentialResolver;

impl GovernanceCredentialResolver for UnusedCredentialResolver {
    fn resolve(
        &self,
        _request: &GovernanceCredentialRequest,
    ) -> bm_sdk::Result<ResolvedGovernanceCredential> {
        Err(bm_sdk::Error::config(
            "memory_learning_service_contract",
            "credential resolver must not run without a binding",
        ))
    }
}

fn two_agent_registry() -> SubjectRegistry {
    let mut registry =
        SubjectRegistry::single_agent_default("owner-shared", "agent-a").expect("registry");
    registry
        .upsert_subject(SubjectDescriptor::agent_persona(
            default_agent_subject_id("agent-b"),
            "Agent B",
        ))
        .expect("agent-b");
    registry
}

fn runtime_for_subject(
    store: MemoryStoreHandle,
    registry: SubjectRegistry,
    agent_id: &str,
) -> Arc<MemoryRuntime> {
    try_runtime_for_subject(store, registry, agent_id).expect("runtime")
}

fn try_runtime_for_subject(
    store: MemoryStoreHandle,
    registry: SubjectRegistry,
    agent_id: &str,
) -> bm_sdk::Result<Arc<MemoryRuntime>> {
    MemoryRuntime::builder()
        .identity(MemoryIdentity::new(agent_id, "owner-shared").expect("identity"))
        .scope(MemoryScope::new("desktop.embedded", "shared-chat").expect("scope"))
        .store(store)
        .subject_registry(registry)
        .subject_id(default_agent_subject_id(agent_id))
        .build()
        .map(Arc::new)
}

fn runtime_for_subject_and_actor(
    store: MemoryStoreHandle,
    registry: SubjectRegistry,
    agent_id: &str,
    actor_subject_id: &str,
) -> Arc<MemoryRuntime> {
    let mounted_subject_id = default_agent_subject_id(agent_id);
    let graph =
        SubjectRelationshipGraph::single_agent_default_for_subject(&registry, &mounted_subject_id)
            .expect("relationship graph");
    Arc::new(
        MemoryRuntime::builder()
            .identity(MemoryIdentity::new(agent_id, "owner-shared").expect("identity"))
            .scope(MemoryScope::new("desktop.embedded", "shared-chat").expect("scope"))
            .store(store)
            .subject_registry(registry.clone())
            .subject_relationship_graph(graph)
            .subject_id(mounted_subject_id.clone())
            .scoped_runtime(SubjectScopedRuntime {
                memory_space_id: registry.memory_space_id,
                mounted_subject_id,
                actor_subject_id: actor_subject_id.to_string(),
                agent_id: agent_id.to_string(),
                relationship_scope: None,
                projection_policy: "subject_aware_default".to_string(),
                write_policy: "subject_candidate_then_space_governance".to_string(),
            })
            .build()
            .expect("runtime"),
    )
}

fn finalize_request() -> MemoryTurnFinalizeRequest {
    MemoryTurnFinalizeRequest {
        turn: CanonicalTurnDelta {
            turn_id: "embedded-turn-1".to_string(),
            conversation: ConversationScope {
                channel: "desktop.embedded".to_string(),
                chat_id: "shared-chat".to_string(),
                conversation_id: Some("conversation-shared".to_string()),
            },
            subject: default_agent_subject_id("agent-b"),
            delivery_status: MemoryTurnDeliveryStatus::Delivered,
            source: MemoryTurnSource {
                ingress: bm_sdk::IngressKind::User,
                channel: "desktop.embedded".to_string(),
                provider: None,
                protocol: MemoryTurnProtocol::Native,
                endpoint: None,
                model_alias: None,
                model_resolved: None,
                request_id: Some("embedded-request-1".to_string()),
                client_conversation_hint: Some("conversation-shared".to_string()),
            },
            actor: None,
            input_messages: vec![TranscriptInputMessage::user("合成的多主体记忆输入")],
            assistant_messages: vec![bm_sdk::TranscriptAssistantMessage::complete(
                TranscriptInputMessage::assistant("合成回复"),
            )],
            tool_observations: Vec::new(),
            external_content_used: false,
            candidate_ids: Vec::new(),
        },
        learning: bm_sdk::PostTurnLearningInputV3::empty(),
        pressure: PressureLevel::Normal,
        mode_input: RuntimeLifecycleModeInput::default(),
    }
}

#[test]
fn embedded_service_attaches_existing_multi_subject_runtimes_with_one_store_authority() {
    let profile = support::host_production_profile();
    let store = MemoryStoreHandle::open(
        StoreBackendConfig::in_memory(profile).expect("in-memory Store config"),
    )
    .expect("Store");
    let registry = two_agent_registry();
    store.initialize_subject_registry(registry.clone()).unwrap();
    let runtime_a = runtime_for_subject(store.clone(), registry.clone(), "agent-a");
    let runtime_b = runtime_for_subject(store.clone(), registry.clone(), "agent-b");
    assert!(runtime_a.learning_service_status_authority().is_err());
    assert!(runtime_a.learning_service_control_authorities().is_err());
    let governor_runtime = runtime_for_subject_and_actor(
        store.clone(),
        registry.clone(),
        "agent-a",
        &bm_sdk::system_governor_subject_id("owner-shared"),
    );
    let service_authority = governor_runtime
        .learning_service_status_authority()
        .expect("SystemGovernor status authority");
    let control_authorities_a = governor_runtime
        .learning_service_control_authorities()
        .expect("SystemGovernor control authorities");
    let governor_runtime_b = runtime_for_subject_and_actor(
        store.clone(),
        registry.clone(),
        "agent-b",
        &bm_sdk::system_governor_subject_id("owner-shared"),
    );
    let control_authorities_b = governor_runtime_b
        .learning_service_control_authorities()
        .expect("subject-b SystemGovernor control authorities");
    let attachment_a_authority = runtime_a
        .learning_attachment_status_authority()
        .expect("agent-a status authority");
    let attachment_b_authority = runtime_b
        .learning_attachment_status_authority()
        .expect("agent-b status authority");
    let (service, attachment_a) = MemoryLearningService::builder(Arc::clone(&runtime_a))
        .control_authorities(control_authorities_a)
        .binding_source(Arc::new(NoBindingSource))
        .credential_resolver(Arc::new(UnusedCredentialResolver))
        .start()
        .expect("official learning service");
    let attachment_b = service
        .attach_runtime(Arc::clone(&runtime_b), control_authorities_b.clone())
        .expect("same Store and registry attachment");
    let durable = attachment_a
        .status(MemoryLearningAttachmentStatusRequest {
            authority: attachment_a_authority.clone(),
        })
        .unwrap()
        .procedural_reconciliation;
    assert_eq!(
        durable.read_availability,
        bm_sdk::ProceduralLearningReadAvailabilityV1::Ready
    );
    assert!(durable.recovery.is_none());
    assert!(
        runtime_a
            .procedural_reconciliation_status(bm_sdk::MemoryProceduralReconciliationStatusRequest {
                authority: attachment_b_authority.clone(),
            })
            .is_err(),
        "a foreign subject cannot inspect the durable recovery reference"
    );
    assert_eq!(
        service
            .status(MemoryLearningServiceStatusRequest {
                authority: service_authority.clone()
            })
            .expect("service status")
            .attachment_count,
        2
    );
    assert_eq!(
        attachment_a
            .status(MemoryLearningAttachmentStatusRequest {
                authority: attachment_a_authority.clone()
            })
            .expect("attachment-a status")
            .mounted_subject_id,
        default_agent_subject_id("agent-a")
    );
    assert_eq!(
        attachment_b
            .status(MemoryLearningAttachmentStatusRequest {
                authority: attachment_b_authority.clone()
            })
            .expect("attachment-b status")
            .mounted_subject_id,
        default_agent_subject_id("agent-b")
    );

    let different_registry = SubjectRegistry::single_agent_default("owner-shared", "agent-a")
        .expect("different registry");
    assert!(matches!(
        try_runtime_for_subject(store.clone(), different_registry, "agent-a"),
        Err(bm_sdk::Error::Conflict { stage: "subject_authority", message })
            if message == "registry_expectation_mismatch"
    ));
    assert!(service
        .attach_runtime(Arc::clone(&runtime_a), control_authorities_b.clone())
        .is_err());
    let different_store = MemoryStoreHandle::open(
        StoreBackendConfig::in_memory(profile).expect("different Store config"),
    )
    .expect("different Store");
    let wrong_store = runtime_for_subject(different_store, registry, "agent-b");
    assert!(service
        .attach_runtime(wrong_store, control_authorities_b)
        .is_err());

    let finalized = runtime_b
        .finalize_turn(finalize_request())
        .expect("finalize through existing embedded runtime");
    let job_id = finalized.memory_consolidation.job_id.expect("job id");
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let job = runtime_b
            .governance_job_status(bm_sdk::MemoryGovernanceJobStatusRequest {
                job_id: job_id.clone(),
            })
            .expect("job status")
            .job;
        if job.status == PostTurnGovernanceJobStatusV2::BlockedConfiguration {
            assert!(job.receipt.is_none());
            break;
        }
        assert!(Instant::now() < deadline, "learning service did not wake");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(runtime_a
        .governance_job_status(bm_sdk::MemoryGovernanceJobStatusRequest {
            job_id: job_id.clone(),
        })
        .is_err());
    let report_deadline = Instant::now() + Duration::from_secs(2);
    loop {
        if attachment_b
            .status(MemoryLearningAttachmentStatusRequest {
                authority: attachment_b_authority.clone(),
            })
            .expect("attachment-b status")
            .last_job_id
            .as_deref()
            == Some(job_id.as_str())
        {
            break;
        }
        assert!(
            Instant::now() < report_deadline,
            "subject-b attachment did not observe its own job"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(attachment_a
        .status(MemoryLearningAttachmentStatusRequest {
            authority: attachment_a_authority.clone()
        })
        .expect("attachment-a status")
        .last_job_id
        .is_none());
    assert!(attachment_a
        .status(MemoryLearningAttachmentStatusRequest {
            authority: attachment_b_authority,
        })
        .is_err());
    service
        .shutdown(Instant::now() + Duration::from_secs(2))
        .expect("bounded shutdown");
}

#[test]
#[cfg(feature = "nonproduction-replay-harness")]
fn reopened_service_discovers_durable_capacity_without_an_old_job_report() {
    use bm_sdk::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct MemoryHeadroom {
        host: RuntimeResourceObservation,
        available: AtomicU64,
    }
    impl RuntimeResourceProbe for MemoryHeadroom {
        fn probe(&self, now: u64) -> bm_sdk::Result<RuntimeResourceObservation> {
            let mut observation = self.host.clone();
            observation.observed_at_unix_secs = now;
            observation.memory_available_bytes = Some(self.available.load(Ordering::Relaxed));
            Ok(observation)
        }
    }
    struct NoExecution;
    impl GovernanceExecutionPort for NoExecution {
        fn execute(
            &mut self,
            _: &AuthorizedGovernanceEnvelope,
            _: &ImmutableGovernanceExecutionBinding,
            _: &GovernanceEgressAuthority,
            _: &mut dyn GovernanceExecutionOperation,
        ) -> std::result::Result<(), GovernanceExecutionPortFailure> {
            panic!("synthetic recovery never calls a Provider")
        }
    }
    let root = std::env::temp_dir().join(format!(
        "bm-entry-capacity-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    {
        let profile = ProfileId::native_dev_full().unwrap();
        let config = StoreBackendConfig::sqlite(root.join("source.db"), profile).unwrap();
        let tools = AgentToolRegistrySnapshot::compact(
            "recovery-tools",
            "host",
            vec![AgentToolDescriptor::compact(
                "validate",
                "Validate",
                "schema-one",
            )],
            1,
        );
        let preparation =
            MemoryStoreHandle::prepare_for_nonproduction_harness(config.clone()).unwrap();
        let host = preparation.runtime_budget();
        let floor = host.static_platform_manifest.memory_floor_bytes;
        let mut observation = (*host.resource_snapshot).clone();
        observation.memory_total_bytes = Some(floor * 8);
        observation.pressure = PressureLevel::Normal;
        let resources = Arc::new(MemoryHeadroom {
            host: observation,
            available: AtomicU64::new(floor),
        });
        let open = || {
            MemoryStoreHandle::open_with_firmware_resource_probe(config.clone(), resources.clone())
                .unwrap()
        };
        let store = open();
        let constrained_limit = store
            .runtime_budget()
            .governed_state_budget
            .max_agent_tool_experience_revisions_per_owner;
        let retained_revisions = constrained_limit + 1;
        let runtime = runtime_for_subject(store.clone(), two_agent_registry(), "agent-a");
        resources.available.store(floor * 4, Ordering::Relaxed);
        runtime.refresh_runtime_resource_snapshot().unwrap();
        assert!(
            store
                .runtime_budget()
                .governed_state_budget
                .max_agent_tool_experience_revisions_per_owner
                > retained_revisions
        );
        runtime.upsert_agent_tool_registry(tools.clone()).unwrap();
        let governor = runtime_for_subject_and_actor(
            store.clone(),
            two_agent_registry(),
            "agent-a",
            &system_governor_subject_id("owner-shared"),
        );
        governor.upsert_agent_tool_registry(tools.clone()).unwrap();
        let spec = ProceduralProducerSpecV1 {
            method_evaluators: Vec::new(),
            binding_id: "execution-observer".into(),
            scope: ProceduralProducerScopeV1 {
                memory_space_id: runtime.memory_space_id().into(),
                mounted_subject_id: runtime.subject_id().into(),
                channel_id: runtime.scope().channel.clone(),
                chat_id: runtime.scope().chat_id.clone(),
            },
            principal: ProceduralProducerPrincipalV1::LocalCapability {
                capability_id: "synthetic-executions".into(),
            },
            source_authority: ProceduralProducerSourceAuthorityV1::RuntimeObservation,
            claims: ProceduralProducerClaimsV1 {
                method_learning_materials: false,
                method_adoptions: false,
                method_task_evaluations: false,
                execution_facts: true,
                method_declarations: false,
                usage_feedback: false,
                source_classifications: vec![ProceduralSourceSensitivity::NonPrivate],
            },
            tools: vec![ProceduralProducerToolV1 {
                registry_ref: tools.registry_ref(),
                tool_id: "validate".into(),
                schema_fingerprint: "schema-one".into(),
            }],
            source_config_ref: "synthetic-host".into(),
        };
        let registered = governor
            .control_procedural_producer(MemoryProceduralProducerControlRequest {
                operation_id: "register-capacity-observer".into(),
                spec: spec.clone(),
                expected_revision: None,
                state: ProceduralProducerStateV1::Active,
            })
            .unwrap();
        let capability = governor
            .procedural_submission_capability(&registered.binding.revision_ref().unwrap())
            .unwrap();
        let engine = MemoryLearningEngine::attach(runtime.clone()).unwrap();
        // Each distinct execution revises the same tool experience. Withdrawing
        // its source then needs to reconcile the retained revisions.
        for ordinal in 0..retained_revisions {
            runtime.refresh_runtime_resource_snapshot().unwrap();
            let mut input = finalize_request();
            input.turn.turn_id = format!("capacity-{ordinal}");
            input.turn.subject = runtime.subject_id().into();
            let fact = ToolExecutionFactV1 {
                observation_id: format!("observation-{ordinal}"),
                call_id: format!("call-{ordinal}"),
                outcome: ToolExecutionOutcome::Succeeded,
                source_sensitivity: ProceduralSourceSensitivity::NonPrivate,
                started_at: None,
                completed_at: None,
            };
            input.turn.tool_observations.push(ToolObservationDigest {
                observation_id: fact.observation_id.clone(),
                call_id: fact.call_id.clone(),
                tool_name: "validate".into(),
                summary: "Validation succeeded".into(),
                external_content: false,
            });
            input.learning = PostTurnLearningInputV3 {
                tool_call_count: 1,
                agent_tool_feedback: vec![AgentToolUsageFeedbackV3 {
                    registry_ref: tools.registry_ref(),
                    tool_id: "validate".into(),
                    schema_fingerprint: "schema-one".into(),
                    execution_facts: vec![fact],
                    method_evidence: vec![],
                }],
                ..PostTurnLearningInputV3::empty()
            };
            let submitted = runtime
                .finalize_turn_with_procedural_evidence(&capability, input)
                .unwrap();
            let mut completed = false;
            for _ in 0..4 {
                let outcome = *engine
                    .run_due_cycle(
                        MemoryLearningCycleRequest {
                            lease_owner: "seed-executions".into(),
                            lease_duration_secs: 60,
                        },
                        &mut NoExecution,
                    )
                    .unwrap()
                    .outcome;
                match outcome {
                    MemoryLearningCycleOutcome::ProceduralCompleted(report) => {
                        assert_eq!(
                            Some(report.job.job_id),
                            submitted.procedural_learning.job_id
                        );
                        assert!(
                            report.receipt.changed_count > 0,
                            "each execution must revise the tool experience"
                        );
                        completed = true;
                        break;
                    }
                    MemoryLearningCycleOutcome::Blocked(report) => {
                        assert_eq!(report.reason, "governance_execution_binding_unavailable")
                    }
                    other => panic!("expected applied tool execution: {other:?}"),
                }
            }
            assert!(completed);
        }
        governor
            .control_procedural_producer(MemoryProceduralProducerControlRequest {
                operation_id: "withdraw-capacity-observer".into(),
                spec,
                expected_revision: Some(registered.binding.revision_ref().unwrap()),
                state: ProceduralProducerStateV1::Revoked,
            })
            .unwrap();
        drop((capability, registered, engine, governor, runtime, store));
        resources.available.store(floor, Ordering::Relaxed);
        let store = open();
        assert_eq!(
            store
                .runtime_budget()
                .governed_state_budget
                .max_agent_tool_experience_revisions_per_owner,
            constrained_limit
        );
        let runtime = runtime_for_subject(store.clone(), two_agent_registry(), "agent-a");
        runtime.upsert_agent_tool_registry(tools.clone()).unwrap();
        let engine = MemoryLearningEngine::attach(runtime.clone()).unwrap();
        let mut blocked = false;
        for _ in 0..32 {
            match *engine
                .run_due_cycle(
                    MemoryLearningCycleRequest {
                        lease_owner: "fill-capacity".into(),
                        lease_duration_secs: 60,
                    },
                    &mut NoExecution,
                )
                .unwrap()
                .outcome
            {
                MemoryLearningCycleOutcome::ProceduralBlocked(report) => {
                    assert_eq!(
                        report.reason,
                        "procedural_reconciliation_capacity_requires_explicit_resume"
                    );
                    blocked = true;
                    break;
                }
                MemoryLearningCycleOutcome::ProceduralReconciliation(page) if !page.completed => {
                    assert!(
                        !page.replayed,
                        "a bounded page must advance before capacity is exhausted"
                    );
                }
                MemoryLearningCycleOutcome::Blocked(_) => {}
                other => panic!("expected actual capacity block: {other:?}"),
            }
        }
        assert!(blocked);
        drop((engine, runtime, store));
        // No old job identity, revision or report survives this boundary.
        resources.available.store(floor * 4, Ordering::Relaxed);
        let store = open();
        let runtime = runtime_for_subject(store.clone(), two_agent_registry(), "agent-a");
        runtime.upsert_agent_tool_registry(tools).unwrap();
        let governor = runtime_for_subject_and_actor(
            store.clone(),
            two_agent_registry(),
            "agent-a",
            &system_governor_subject_id("owner-shared"),
        );
        let authority = runtime.learning_attachment_status_authority().unwrap();
        let discovered = runtime
            .procedural_reconciliation_status(MemoryProceduralReconciliationStatusRequest {
                authority: authority.clone(),
            })
            .unwrap();
        let recovery = discovered
            .recovery
            .clone()
            .expect("public recovery discovery after reopen");
        let before = store.export_replay_snapshot().unwrap();
        assert!(runtime
            .resume_procedural_reconciliation(MemoryProceduralReconciliationResumeRequest {
                operation_id: "agent-cannot-resume".into(),
                job_id: recovery.job_id.clone(),
                expected_state_revision: recovery.expected_state_revision,
            })
            .is_err());
        assert_eq!(store.export_replay_snapshot().unwrap(), before);
        let (service, attachment) = MemoryLearningService::builder(runtime.clone())
            .control_authorities(governor.learning_service_control_authorities().unwrap())
            .binding_source(Arc::new(NoBindingSource))
            .credential_resolver(Arc::new(UnusedCredentialResolver))
            .start()
            .unwrap();
        for _ in 0..3 {
            attachment.wake().unwrap();
            let status = attachment
                .status(MemoryLearningAttachmentStatusRequest {
                    authority: authority.clone(),
                })
                .unwrap();
            assert_eq!(status.state, "blocked_capacity");
            assert_eq!(status.procedural_reconciliation, discovered);
        }
        governor
            .resume_procedural_reconciliation(MemoryProceduralReconciliationResumeRequest {
                operation_id: "host-explicit-capacity-resume".into(),
                job_id: recovery.job_id.clone(),
                expected_state_revision: recovery.expected_state_revision,
            })
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            attachment.wake().unwrap();
            let status = attachment
                .status(MemoryLearningAttachmentStatusRequest {
                    authority: authority.clone(),
                })
                .unwrap();
            assert_ne!(
                status.state, "blocked_capacity",
                "durable resume overrides old progress immediately"
            );
            assert!(status.procedural_reconciliation.recovery.is_none());
            if status.procedural_reconciliation.read_availability
                == ProceduralLearningReadAvailabilityV1::Ready
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "official worker must finish real recovery"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        service
            .shutdown(Instant::now() + Duration::from_secs(2))
            .unwrap();
        let before = store.export_replay_snapshot().unwrap();
        assert!(governor
            .resume_procedural_reconciliation(MemoryProceduralReconciliationResumeRequest {
                operation_id: "stale-capacity-resume".into(),
                job_id: recovery.job_id,
                expected_state_revision: recovery.expected_state_revision,
            })
            .is_err());
        assert_eq!(store.export_replay_snapshot().unwrap(), before);
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[cfg(feature = "nonproduction-replay-harness")]
#[test]
fn rejected_start_and_attach_leave_every_candidate_store_unchanged() {
    let profile = support::host_production_profile();
    let store = MemoryStoreHandle::open(
        StoreBackendConfig::in_memory(profile).expect("in-memory Store config"),
    )
    .expect("Store");
    let registry = two_agent_registry();
    let runtime_a = runtime_for_subject(store.clone(), registry.clone(), "agent-a");
    let runtime_b = runtime_for_subject(store.clone(), registry.clone(), "agent-b");
    let governor_a = runtime_for_subject_and_actor(
        store.clone(),
        registry.clone(),
        "agent-a",
        &bm_sdk::system_governor_subject_id("owner-shared"),
    );
    let governor_b = runtime_for_subject_and_actor(
        store.clone(),
        registry.clone(),
        "agent-b",
        &bm_sdk::system_governor_subject_id("owner-shared"),
    );
    let controls_a = governor_a
        .learning_service_control_authorities()
        .expect("agent-a governor controls");
    let controls_b = governor_b
        .learning_service_control_authorities()
        .expect("agent-b governor controls");
    let source = Arc::new(MutableBindingSource::new());

    let before_wrong_start = store
        .export_replay_snapshot()
        .expect("snapshot before start");
    assert!(MemoryLearningService::builder(Arc::clone(&runtime_a))
        .control_authorities(controls_b.clone())
        .binding_source(source.clone())
        .credential_resolver(Arc::new(UnusedCredentialResolver))
        .start()
        .is_err());
    assert_eq!(
        store
            .export_replay_snapshot()
            .expect("snapshot after start"),
        before_wrong_start,
        "wrong start control authority must have zero durable effect"
    );

    let (service, _attachment_a) = MemoryLearningService::builder(Arc::clone(&runtime_a))
        .control_authorities(controls_a.clone())
        .binding_source(source.clone())
        .credential_resolver(Arc::new(UnusedCredentialResolver))
        .worker_limits(bm_entry::MemoryLearningWorkerLimits {
            max_attachments: 1,
            ..bm_entry::MemoryLearningWorkerLimits::default()
        })
        .start()
        .expect("valid service");

    source.set_revision(2);
    let before_wrong_control = store
        .export_replay_snapshot()
        .expect("snapshot before wrong control");
    assert!(service
        .attach_runtime(Arc::clone(&runtime_b), controls_a)
        .is_err());
    assert_eq!(
        store
            .export_replay_snapshot()
            .expect("snapshot after wrong control"),
        before_wrong_control,
        "wrong attach control authority must have zero durable effect"
    );

    let wrong_registry =
        SubjectRegistry::single_agent_default("owner-shared", "agent-b").expect("wrong registry");
    source.set_revision(3);
    let before_wrong_registry = store
        .export_replay_snapshot()
        .expect("snapshot before wrong registry");
    assert!(matches!(
        try_runtime_for_subject(store.clone(), wrong_registry, "agent-b"),
        Err(bm_sdk::Error::Conflict { stage: "subject_authority", message })
            if message == "registry_expectation_mismatch"
    ));
    assert_eq!(
        store
            .export_replay_snapshot()
            .expect("snapshot after wrong registry"),
        before_wrong_registry,
        "wrong registry must have zero durable effect"
    );

    let other_store = MemoryStoreHandle::open(
        StoreBackendConfig::in_memory(profile).expect("other in-memory Store config"),
    )
    .expect("other Store");
    let other_runtime = runtime_for_subject(other_store.clone(), registry.clone(), "agent-b");
    let other_governor = runtime_for_subject_and_actor(
        other_store.clone(),
        registry.clone(),
        "agent-b",
        &bm_sdk::system_governor_subject_id("owner-shared"),
    );
    let other_controls = other_governor
        .learning_service_control_authorities()
        .expect("other-store controls");
    source.set_revision(4);
    let before_service_store = store
        .export_replay_snapshot()
        .expect("service store before wrong Store");
    let before_other_store = other_store
        .export_replay_snapshot()
        .expect("other Store before wrong Store");
    assert!(service
        .attach_runtime(other_runtime, other_controls)
        .is_err());
    assert_eq!(
        store
            .export_replay_snapshot()
            .expect("service Store after wrong Store"),
        before_service_store,
        "wrong Store must not mutate the service Store"
    );
    assert_eq!(
        other_store
            .export_replay_snapshot()
            .expect("other Store after wrong Store"),
        before_other_store,
        "wrong Store must not mutate the candidate Store"
    );

    source.set_revision(5);
    let before_capacity = store
        .export_replay_snapshot()
        .expect("snapshot before capacity rejection");
    assert!(service.attach_runtime(runtime_b, controls_b).is_err());
    assert_eq!(
        store
            .export_replay_snapshot()
            .expect("snapshot after capacity rejection"),
        before_capacity,
        "capacity exhaustion must have zero durable effect"
    );

    service
        .shutdown(Instant::now() + Duration::from_secs(2))
        .expect("bounded shutdown");
}

#[cfg(feature = "nonproduction-replay-harness")]
#[test]
fn attach_and_shutdown_share_one_linearized_admission_boundary() {
    let profile = support::host_production_profile();
    let store = MemoryStoreHandle::open(
        StoreBackendConfig::in_memory(profile).expect("in-memory Store config"),
    )
    .expect("Store");
    let registry = two_agent_registry();
    let runtime_a = runtime_for_subject(store.clone(), registry.clone(), "agent-a");
    let runtime_b = runtime_for_subject(store.clone(), registry.clone(), "agent-b");
    let governor_a = runtime_for_subject_and_actor(
        store.clone(),
        registry.clone(),
        "agent-a",
        &bm_sdk::system_governor_subject_id("owner-shared"),
    );
    let governor_b = runtime_for_subject_and_actor(
        store.clone(),
        registry,
        "agent-b",
        &bm_sdk::system_governor_subject_id("owner-shared"),
    );
    let controls_a = governor_a
        .learning_service_control_authorities()
        .expect("agent-a governor controls");
    let controls_b = governor_b
        .learning_service_control_authorities()
        .expect("agent-b governor controls");
    let source = Arc::new(BlockingBindingSource::new());
    let (service, _attachment_a) = MemoryLearningService::builder(runtime_a)
        .control_authorities(controls_a)
        .binding_source(source.clone())
        .credential_resolver(Arc::new(UnusedCredentialResolver))
        .worker_limits(bm_entry::MemoryLearningWorkerLimits {
            max_attachments: 2,
            ..bm_entry::MemoryLearningWorkerLimits::default()
        })
        .start()
        .expect("valid service");

    source.block_next_install(2);
    let attach_service = service.clone();
    let attach_runtime = Arc::clone(&runtime_b);
    let attach_thread =
        std::thread::spawn(move || attach_service.attach_runtime(attach_runtime, controls_b));
    source.wait_until_install_is_blocked();

    let shutdown_service = service.clone();
    let (shutdown_tx, shutdown_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let result = shutdown_service.shutdown(Instant::now() + Duration::from_secs(2));
        shutdown_tx.send(result).expect("shutdown result receiver");
    });
    assert!(matches!(
        shutdown_rx.recv_timeout(Duration::from_millis(100)),
        Err(std::sync::mpsc::RecvTimeoutError::Timeout)
    ));

    source.release_install();
    let _attachment_b = attach_thread
        .join()
        .expect("attach thread")
        .expect("attach linearized before shutdown");
    shutdown_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("shutdown completion")
        .expect("bounded shutdown");

    source.inner.set_revision(3);
    let before_rejected_attach = store
        .export_replay_snapshot()
        .expect("snapshot before stopped attach");
    assert!(service
        .attach_runtime(
            runtime_b,
            governor_b
                .learning_service_control_authorities()
                .expect("post-shutdown controls")
        )
        .is_err());
    assert_eq!(
        store
            .export_replay_snapshot()
            .expect("snapshot after stopped attach"),
        before_rejected_attach,
        "attach rejected after shutdown must have zero durable effect"
    );
}

#[test]
fn dropping_the_last_service_handle_stops_the_worker_with_live_attachment_handles() {
    let profile = support::host_production_profile();
    let store = MemoryStoreHandle::open(
        StoreBackendConfig::in_memory(profile).expect("in-memory Store config"),
    )
    .expect("Store");
    let registry = two_agent_registry();
    let runtime = runtime_for_subject(store.clone(), registry.clone(), "agent-a");
    let governor_runtime = runtime_for_subject_and_actor(
        store,
        registry,
        "agent-a",
        &bm_sdk::system_governor_subject_id("owner-shared"),
    );
    let control_authorities = governor_runtime
        .learning_service_control_authorities()
        .expect("SystemGovernor control authorities");
    let (service, attachment) = MemoryLearningService::builder(runtime)
        .control_authorities(control_authorities)
        .binding_source(Arc::new(NoBindingSource))
        .credential_resolver(Arc::new(UnusedCredentialResolver))
        .start()
        .expect("official learning service");
    drop(service);
    assert!(
        attachment.wake().is_err(),
        "last service handle drop must immediately fence new work"
    );
}

#[test]
fn default_non_subject_wide_wakes_on_reopened_same_scope_runtime_without_double_wake() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct CountingWakeSink(AtomicUsize);
    impl bm_sdk::MemoryLearningWakeSink for CountingWakeSink {
        fn wake(&self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    let profile = support::host_production_profile();
    let store = MemoryStoreHandle::open(
        StoreBackendConfig::in_memory(profile).expect("in-memory Store config"),
    )
    .expect("Store");
    let registry = two_agent_registry();
    let rt_attached = runtime_for_subject(store.clone(), registry.clone(), "agent-a");
    let rt_reopened_same_scope = runtime_for_subject(store.clone(), registry.clone(), "agent-a");
    let rt_other_chat = Arc::new(
        MemoryRuntime::builder()
            .identity(MemoryIdentity::new("agent-a", "owner-shared").expect("identity"))
            .scope(MemoryScope::new("desktop.embedded", "other-chat").expect("other chat scope"))
            .store(store.clone())
            .subject_registry(registry.clone())
            .subject_id(default_agent_subject_id("agent-a"))
            .build()
            .expect("other chat runtime"),
    );
    let governor = runtime_for_subject_and_actor(
        store,
        registry,
        "agent-a",
        &bm_sdk::system_governor_subject_id("owner-shared"),
    );
    let controls = governor
        .learning_service_control_authorities()
        .expect("governor controls");

    let counter = Arc::new(CountingWakeSink(AtomicUsize::new(0)));
    rt_attached.register_learning_wake_sink(counter.clone());
    // Re-registering the same sink must deduplicate and never double-wake.
    rt_attached.register_learning_wake_sink(counter.clone());

    let (service, _attachment) = MemoryLearningService::builder(Arc::clone(&rt_attached))
        .control_authorities(controls)
        .binding_source(Arc::new(NoBindingSource))
        .credential_resolver(Arc::new(UnusedCredentialResolver))
        .worker_limits(bm_entry::MemoryLearningWorkerLimits {
            reconciliation_interval_ms: 60_000,
            ..bm_entry::MemoryLearningWorkerLimits::default()
        })
        .start()
        .expect("default !subject_wide service");

    // Different chat on the same subject must not wake ExactScope sink.
    let mut other_req = finalize_request();
    other_req.turn.subject = default_agent_subject_id("agent-a");
    other_req.turn.turn_id = "turn-other".to_string();
    other_req.turn.conversation.chat_id = "other-chat".to_string();
    other_req.turn.conversation.conversation_id = Some("conv-other".to_string());
    rt_other_chat
        .finalize_turn(other_req)
        .expect("other chat finalize");
    assert_eq!(counter.0.load(Ordering::SeqCst), 0);

    // Same scope on a newly opened MemoryRuntime handle must wake in milliseconds, exactly once.
    let mut same_scope_req = finalize_request();
    same_scope_req.turn.subject = default_agent_subject_id("agent-a");
    same_scope_req.turn.turn_id = "turn-reopen".to_string();
    same_scope_req.turn.conversation.conversation_id = Some("conv-reopen".to_string());
    let started = Instant::now();
    let finalized = rt_reopened_same_scope
        .finalize_turn(same_scope_req)
        .expect("reopened runtime finalize");
    let job_id = finalized.memory_consolidation.job_id.expect("job id");
    assert_eq!(
        counter.0.load(Ordering::SeqCst),
        1,
        "same-scope submission via separate MemoryRuntime must wake ExactScope exactly once"
    );

    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let status = rt_attached
            .governance_job_status(bm_sdk::MemoryGovernanceJobStatusRequest {
                job_id: job_id.clone(),
            })
            .expect("job status")
            .job
            .status;
        if status == PostTurnGovernanceJobStatusV2::BlockedConfiguration {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "default !subject_wide service did not wake promptly from reopened runtime; status={status:?}"
        );
        std::thread::sleep(Duration::from_millis(15));
    }
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "wake should not fall back to 60s reconciliation interval"
    );

    service
        .shutdown(Instant::now() + Duration::from_secs(2))
        .expect("bounded shutdown");
}

#[cfg(feature = "nonproduction-replay-harness")]
#[test]
fn provider_config_and_permission_callbacks_do_not_hold_attachments_lock() {
    let profile = support::host_production_profile();
    let store = MemoryStoreHandle::open(
        StoreBackendConfig::in_memory(profile).expect("in-memory Store config"),
    )
    .expect("Store");
    let registry = two_agent_registry();
    let runtime_a = runtime_for_subject(store.clone(), registry.clone(), "agent-a");
    let runtime_b = runtime_for_subject(store.clone(), registry.clone(), "agent-b");
    let governor_a = runtime_for_subject_and_actor(
        store.clone(),
        registry.clone(),
        "agent-a",
        &bm_sdk::system_governor_subject_id("owner-shared"),
    );
    let governor_b = runtime_for_subject_and_actor(
        store,
        registry,
        "agent-b",
        &bm_sdk::system_governor_subject_id("owner-shared"),
    );
    let controls_a = governor_a
        .learning_service_control_authorities()
        .expect("controls a");
    let controls_b = governor_b
        .learning_service_control_authorities()
        .expect("controls b");
    let status_authority = governor_a
        .learning_service_status_authority()
        .expect("status authority");
    let source = Arc::new(BlockingBindingSource::new());

    let (service, attachment_a) = MemoryLearningService::builder(runtime_a)
        .control_authorities(controls_a)
        .binding_source(source.clone())
        .credential_resolver(Arc::new(UnusedCredentialResolver))
        .worker_limits(bm_entry::MemoryLearningWorkerLimits {
            max_attachments: 2,
            ..bm_entry::MemoryLearningWorkerLimits::default()
        })
        .start()
        .expect("service start");

    source.block_next_install(2);
    let cfg_service = service.clone();
    let cfg_thread = std::thread::spawn(move || {
        cfg_service.provider_config_changed("primary-provider", 2, "op-cfg-lockfree")
    });
    source.wait_until_install_is_blocked();

    // While provider_config_changed is blocked in current_binding(), attachments lock must be free.
    let probe_started = Instant::now();
    service.wake();
    let _ = service
        .status(MemoryLearningServiceStatusRequest {
            authority: status_authority.clone(),
        })
        .expect("status while config callback blocked");
    let attachment_b = service
        .attach_runtime(runtime_b, controls_b)
        .expect("attach while config callback blocked");
    attachment_a.detach().expect("detach while blocked");
    assert!(
        probe_started.elapsed() < Duration::from_secs(1),
        "wake/attach/detach must not block behind provider_config_changed"
    );

    source.release_install();
    cfg_thread
        .join()
        .expect("cfg thread")
        .expect("provider_config_changed completes cleanly");

    service.provider_config_disabled();
    let report = service
        .status(MemoryLearningServiceStatusRequest {
            authority: status_authority,
        })
        .expect("status after disable");
    assert!(!report.binding_ready);
    drop(attachment_b);
    service
        .shutdown(Instant::now() + Duration::from_secs(2))
        .expect("bounded shutdown");
}
