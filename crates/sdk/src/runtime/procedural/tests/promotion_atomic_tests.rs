use super::*;
use crate::{
    CanonicalTurnDelta, ConversationScope, MemoryTurnDeliveryStatus, MemoryTurnProtocol,
    MemoryTurnSource, PostTurnLearningInputV3, StoreBackendConfig, ToolObservationDigest,
    TranscriptInputMessage,
};
#[allow(unused_imports)]
use bm_core::compact_runtime::CompactSortExt;

struct Clock;

#[test]
fn primitive_method_material_delete_requires_governed_transaction() {
    let root = std::env::temp_dir().join(format!(
        "bm-method-primitive-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let profile = ProfileId::native_dev_full().unwrap();
    let configs = vec![
        StoreBackendConfig::in_memory(profile).unwrap(),
        #[cfg(feature = "sqlite-store")]
        StoreBackendConfig::sqlite(root.join("sqlite.db"), profile).unwrap(),
    ];
    for config in configs {
        let (platform, memory, input) = fixture(config);
        complete(&platform, &memory, input).unwrap();
        let before = platform.export_store_snapshot().unwrap();
        let (material_key, material_value) = before
            .json
            .get(crate::runtime::procedural_store::AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE)
            .and_then(|entries| entries.iter().next())
            .expect("real production method material positive control");
        let mut gplan = crate::runtime::scoped_adapters::governed_commit::GovernedMutationPlan::new(
            "primitive-method-delete-without-governance",
            "unrelated.empty.metadata",
            memory.memory_write_transaction_scope(),
        );
        gplan
            .preconditions
            .push(crate::storage::types::Precondition::JsonExact {
                namespace:
                    crate::runtime::procedural_store::AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE
                        .to_string(),
                key: material_key.clone(),
                expected: material_value.clone(),
            });
        gplan
            .mutations
            .push(crate::storage::types::Mutation::DeleteJson {
                namespace:
                    crate::runtime::procedural_store::AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE
                        .to_string(),
                key: material_key.clone(),
            });
        gplan.runtime_budget = Some(memory.runtime_budget());
        let error = platform
            .commit_governed_mutation_plan(gplan.clone())
            .unwrap_err();
        assert_eq!(error.stage(), "method_transaction_authority");
        assert_eq!(platform.export_store_snapshot().unwrap(), before);

        // Piggybacking a no-op DeleteJsonIfPresent on a governance namespace must NOT bypass authority.
        let mut bypass = gplan;
        bypass
            .mutations
            .push(crate::storage::types::Mutation::DeleteJsonIfPresent {
                namespace: bm_core::memory::POST_TURN_GOVERNANCE_JOB_NAMESPACE.to_string(),
                key: "nonexistent-bypass-job".to_string(),
            });
        let bypass_err = platform.commit_governed_mutation_plan(bypass).unwrap_err();
        assert_eq!(bypass_err.stage(), "method_transaction_authority");
        assert_eq!(platform.export_store_snapshot().unwrap(), before);
    }
    std::fs::remove_dir_all(root).unwrap();
}

impl crate::MemoryClock for Clock {
    fn now_secs(&self) -> u64 {
        1_800_000_000
    }
}

fn registry() -> AgentToolRegistrySnapshot {
    AgentToolRegistrySnapshot::compact(
        "promotion-test-tools",
        "host",
        vec![bm_core::skills::AgentToolDescriptor::compact(
            "archive.unpack",
            "Unpack archive",
            "schema-v1",
        )],
        1_800_000_000,
    )
}

fn request(memory: &MemoryRuntime, turn: &str) -> MemoryTurnFinalizeRequest {
    let observations = ["first", "second"]
        .into_iter()
        .map(|call| bm_core::memory::ToolExecutionFactV1 {
            observation_id: format!("{turn}-{call}"),
            call_id: format!("call-{turn}-{call}"),
            outcome: bm_core::memory::ToolExecutionOutcome::Succeeded,
            source_sensitivity: bm_core::memory::ProceduralSourceSensitivity::NonPrivate,
            started_at: Some(1_800_000_000),
            completed_at: Some(1_800_000_000),
        })
        .collect::<Vec<_>>();
    MemoryTurnFinalizeRequest {
            turn: CanonicalTurnDelta {
                turn_id: turn.into(),
                conversation: ConversationScope {
                    channel: "sdk.direct".into(),
                    chat_id: "atomic-promotion-chat".into(),
                    conversation_id: Some("atomic-promotion-chat".into()),
                },
                subject: memory.subject_id().into(),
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
                assistant_messages: vec![bm_core::memory::TranscriptAssistantMessage::complete(
                    TranscriptInputMessage::assistant("Archive verified"),
                )],
                tool_observations: observations
                    .iter()
                    .map(|value| ToolObservationDigest {
                        observation_id: value.observation_id.clone(),
                        call_id: value.call_id.clone(),
                        tool_name: "archive.unpack".into(),
                        summary: "synthetic successful archive operation".into(),
                        external_content: false,
                    })
                    .collect(),
                external_content_used: false,
                candidate_ids: vec![],
            },
            learning: PostTurnLearningInputV3 {
                tool_call_count: 2,
                agent_tool_feedback: vec![bm_core::memory::AgentToolUsageFeedbackV3 {
                    registry_ref: registry().registry_ref(),
                    tool_id: "archive.unpack".into(),
                    schema_fingerprint: "schema-v1".into(),
                    method_evidence: vec![bm_core::memory::ToolMethodEvidenceV1 {
                        method_id: format!("method-{turn}"), task_signature: "unpack archive".into(),
                        body: "1. Inspect the archive manifest\n2. Extract entries into the workspace\n3. Verify output checksums".into(),
                        execution_refs: observations.iter().map(|fact| fact.observation_id.clone()).collect(),
                        source_sensitivity: bm_core::memory::ProceduralSourceSensitivity::NonPrivate, external_content: false,
                    }],
                    execution_facts: observations,
                }],
                ..PostTurnLearningInputV3::empty()
            },
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
        }
}

// A declaration only establishes a Candidate. Promotion requires actual
// adoption of that retained method plus independent, registered task results.
fn task_request(memory: &MemoryRuntime, turn: &str) -> MemoryTurnFinalizeRequest {
    use bm_core::memory::{
        MethodAdoptionEvidenceV1, MethodAdoptionStatusV1, MethodTaskEvaluationV1,
        MethodTaskOutcomeV1, ProceduralProducerToolV1,
    };
    let mut input = request(memory, turn);
    let method = memory
        .discover_method_trials(crate::MemoryMethodTrialRequest {
            tool: ProceduralProducerToolV1 {
                registry_ref: registry().registry_ref(),
                tool_id: "archive.unpack".into(),
                schema_fingerprint: "schema-v1".into(),
            },
            max_candidates: 8,
        })
        .unwrap()
        .candidates
        .into_iter()
        .find(|candidate| {
            candidate.procedure == input.learning.agent_tool_feedback[0].method_evidence[0].body
        })
        .expect("the real declaration must expose an exact Candidate before task adoption")
        .method;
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
            task_id: turn.into(),
            adoption: MethodAdoptionStatusV1::Adopted,
            observation_refs: observations.clone(),
        });
    input
        .learning
        .method_task_evaluations
        .push(MethodTaskEvaluationV1 {
            method,
            task_id: turn.into(),
            task_root_id: format!("archive-task-{turn}"),
            independence_group: format!("independent-archive-scenario-{turn}"),
            evaluator_id: "archive-checksum-verifier".into(),
            evaluator_revision: 1,
            outcome: MethodTaskOutcomeV1::Passed,
            observation_refs: observations,
        });
    input
}

fn fixture(
    config: StoreBackendConfig,
) -> (
    StorePlatform,
    MemoryRuntime,
    ProceduralFeedbackCompletionInput,
) {
    fixture_at_times(config, 1_800_000_000, 1_800_000_000)
}

fn fixture_at_times(
    config: StoreBackendConfig,
    first_time: u64,
    second_time: u64,
) -> (
    StorePlatform,
    MemoryRuntime,
    ProceduralFeedbackCompletionInput,
) {
    struct AdjustableClock(std::sync::atomic::AtomicU64);
    impl crate::MemoryClock for AdjustableClock {
        fn now_secs(&self) -> u64 {
            self.0.load(std::sync::atomic::Ordering::SeqCst)
        }
    }
    let clock = Arc::new(AdjustableClock(std::sync::atomic::AtomicU64::new(
        first_time,
    )));
    let platform = StorePlatform::open(config).unwrap();
    let memory = MemoryRuntime::builder()
        .identity(MemoryIdentity::new("atomic-agent", "atomic-owner").unwrap())
        .scope(MemoryScope::new("sdk.direct", "atomic-promotion-chat").unwrap())
        .store(crate::MemoryStoreHandle::from_platform(platform.clone()))
        .clock(clock.clone())
        .capability_policy(MemoryCapabilityPolicy::strict_profile())
        .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
        .agent_tool_registry(registry())
        .build()
        .unwrap();
    let capability = submission_capability(&platform, &memory, false);
    let declared = memory
        .finalize_turn_with_procedural_evidence(
            &capability,
            request(&memory, "candidate-declaration"),
        )
        .unwrap();
    let declaration = memory
        .claim_due_procedural_feedback_job(
            &declared.procedural_learning.job_id.unwrap(),
            "atomic-worker",
            1_800_000_060,
        )
        .unwrap();
    memory
        .run_claimed_procedural_feedback_job(&declaration, "atomic-worker")
        .unwrap();
    assert!(
        platform
            .read_json_namespace(crate::runtime::recall_store::RUNTIME_SKILL_RECORD_NAMESPACE)
            .unwrap()
            .is_empty(),
        "a real method declaration must not invent task success or promote a skill"
    );
    let first = memory
        .finalize_turn_with_procedural_evidence(&capability, task_request(&memory, "first-source"))
        .unwrap();
    let first = memory
        .claim_due_procedural_feedback_job(
            &first.procedural_learning.job_id.unwrap(),
            "atomic-worker",
            1_800_000_060,
        )
        .unwrap();
    memory
        .run_claimed_procedural_feedback_job(&first, "atomic-worker")
        .unwrap();
    clock
        .0
        .store(second_time, std::sync::atomic::Ordering::SeqCst);
    let second = memory
        .finalize_turn_with_procedural_evidence(&capability, task_request(&memory, "second-source"))
        .unwrap();
    let job = memory
        .claim_due_procedural_feedback_job(
            &second.procedural_learning.job_id.unwrap(),
            "atomic-worker",
            1_800_000_060,
        )
        .unwrap();
    let input = completion_input(&platform, &memory, &job);
    (platform, memory, input)
}

fn completion_input(
    platform: &StorePlatform,
    memory: &MemoryRuntime,
    job: &ProceduralFeedbackJobV2,
) -> ProceduralFeedbackCompletionInput {
    let key = ConversationKey::new(
        memory.memory_space_id(),
        "sdk.direct",
        "atomic-promotion-chat",
    )
    .unwrap();
    let record = platform
        .transcript_store()
        .get_turn(&key, memory.subject_id(), "second-source")
        .unwrap()
        .unwrap();
    let mut planned = memory
        .plan_agent_tool_feedback_application(
            job,
            &record,
            record.learning_evidence.as_ref().unwrap(),
            memory.config.clock.now_secs(),
        )
        .unwrap();
    assert!(planned.owner_bindings.iter().any(|binding| matches!(binding, bm_core::memory::ProceduralAppliedOwnerBindingV1::RuntimeSkill { .. })),
            "real two-source production plan must include the Runtime promotion before failure injection");
    let turn_fence =
        crate::runtime::transcript_store::catalog_state::TranscriptTurnCasFence::load_settled(
            platform.storage(),
            &key,
            memory.subject_id(),
            "second-source",
        )
        .unwrap();
    planned
        .preconditions
        .push(turn_fence.into_exact_precondition());
    // Retain the same exact method/task proof read set as the production
    // run_claimed path before injecting Store failures below.
    let method_preconditions = platform
        .procedural_store()
        .method_application_preconditions(
            job,
            &planned.mutations,
            &planned.owner_bindings,
            &planned.preconditions,
            platform.capacity(),
            memory.config.clock.now_secs(),
        )
        .unwrap();
    merge_all_preconditions(&mut planned.preconditions, method_preconditions).unwrap();
    ProceduralFeedbackCompletionInput {
        job_id: job.job_id.clone(),
        lease_owner: "atomic-worker".into(),
        lease_epoch: job.lease_epoch,
        operation_id: format!("procedural-feedback-{}", job.job_id),
        actor_subject_id: memory.config.scoped_runtime.actor_subject_id.clone(),
        experience_mutations: planned.mutations,
        experience_preconditions: planned.preconditions,
        applied_owner_bindings: planned.owner_bindings,
        accepted_count: planned.accepted_count,
        partially_accepted_count: planned.partially_accepted_count,
        method_dispositions: planned.method_dispositions,
        deferred_count: planned.deferred_count,
        rejected_count: planned.rejected_count,
        changed_count: planned.changed_count,
        reason_digest: sha256_field_digest(&[b"synthetic-promotion-completion"]),
        completed_at: memory.config.clock.now_secs(),
    }
}

fn complete(
    platform: &StorePlatform,
    memory: &MemoryRuntime,
    input: ProceduralFeedbackCompletionInput,
) -> Result<ProceduralFeedbackCompletionOutcome> {
    complete_procedural_feedback_job(
        platform.storage(),
        &memory.memory_write_transaction_scope(),
        &memory.runtime_budget(),
        input,
    )
}

fn task_test_governor(platform: &StorePlatform, memory: &MemoryRuntime) -> MemoryRuntime {
    let mut scoped = memory.scoped_runtime().clone();
    scoped.actor_subject_id = memory
        .subject_registry()
        .system_governor()
        .unwrap()
        .subject_id
        .clone();
    let governor = MemoryRuntime::builder()
        .identity(memory.identity().clone())
        .scope(memory.scope().clone())
        .store(crate::MemoryStoreHandle::from_platform(platform.clone()))
        .clock(Arc::new(Clock))
        .subject_registry(memory.subject_registry().clone())
        .scoped_runtime(scoped)
        .agent_tool_registry(registry())
        .capability_policy(MemoryCapabilityPolicy::strict_profile())
        .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
        .build()
        .unwrap();
    governor
}

fn submission_capability(
    platform: &StorePlatform,
    memory: &MemoryRuntime,
    model: bool,
) -> crate::MemoryProceduralSubmissionCapability {
    use bm_core::memory::*;
    let governor = task_test_governor(platform, memory);
    let id = if model {
        "synthetic-model"
    } else {
        "synthetic-executor"
    };
    let spec = ProceduralProducerSpecV1 {
        binding_id: id.into(),
        scope: governor.procedural_producer_scope(),
        principal: ProceduralProducerPrincipalV1::LocalCapability {
            capability_id: id.into(),
        },
        source_authority: if model {
            ProceduralProducerSourceAuthorityV1::ModelInferred {
                subject_id: memory.subject_id().into(),
            }
        } else {
            ProceduralProducerSourceAuthorityV1::RuntimeObservation
        },
        claims: ProceduralProducerClaimsV1 {
            execution_facts: !model,
            method_declarations: true,
            usage_feedback: false,
            method_learning_materials: false,
            method_adoptions: !model,
            method_task_evaluations: !model,
            source_classifications: vec![ProceduralSourceSensitivity::NonPrivate],
        },
        tools: vec![ProceduralProducerToolV1 {
            registry_ref: registry().registry_ref(),
            tool_id: "archive.unpack".into(),
            schema_fingerprint: "schema-v1".into(),
        }],
        method_evaluators: if model {
            Vec::new()
        } else {
            vec![MethodTaskEvaluatorV1 {
                id: "archive-checksum-verifier".into(),
                revision: 1,
            }]
        },
        source_config_ref: id.into(),
    };
    let binding = governor
        .control_procedural_producer(crate::MemoryProceduralProducerControlRequest {
            operation_id: format!("register-{id}"),
            spec,
            state: ProceduralProducerStateV1::Active,
            expected_revision: None,
        })
        .unwrap()
        .binding;
    governor
        .procedural_submission_capability(&binding.revision_ref().unwrap())
        .unwrap()
}

fn fill_with_durable_observation_jobs(
    platform: &StorePlatform,
    memory: &MemoryRuntime,
    minimum_ledgers: usize,
    minimum_entries: usize,
) {
    let capability = submission_capability(platform, memory, true);
    let mut index = 0;
    loop {
        // This long-running synthetic host owns resource refresh, just as
        // Entry does in production. Request paths must not probe live state.
        memory.refresh_runtime_resource_snapshot().unwrap();
        // Ledger tests need only this namespace. Exporting and validating the whole
        // growing Store on every turn makes the fixture dominate the budget check.
        let enough_ledgers = minimum_ledgers == 0
            || platform
                .read_json_namespace(
                    crate::runtime::recall_store::PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE,
                )
                .unwrap()
                .len()
                >= minimum_ledgers;
        if enough_ledgers {
            if minimum_entries == 0 {
                break;
            }
            let snapshot = platform.export_store_snapshot().unwrap();
            let entry_count: usize = snapshot
                .json
                .values()
                .map(std::collections::BTreeMap::len)
                .sum::<usize>()
                + snapshot
                    .blobs
                    .values()
                    .map(std::collections::BTreeMap::len)
                    .sum::<usize>();
            if entry_count >= minimum_entries {
                break;
            }
        }
        assert!(
            index < minimum_ledgers.max(minimum_entries),
            "each durable observation must add a ledger and a store entry"
        );
        let mut input = request(memory, &format!("capacity-evidence-{index}"));
        input.learning.agent_tool_feedback[0]
            .execution_facts
            .clear();
        input.learning.agent_tool_feedback[0].method_evidence[0]
            .execution_refs
            .clear();
        input.learning.agent_tool_feedback[0].method_evidence[0].task_signature =
            format!("synthetic capacity observation {index}");
        let job_id = memory
            .finalize_turn_with_procedural_evidence(&capability, input)
            .unwrap()
            .procedural_learning
            .job_id
            .unwrap();
        let claimed = memory
            .claim_due_procedural_feedback_job(&job_id, "capacity-worker", 1_800_000_060)
            .unwrap();
        memory
            .run_claimed_procedural_feedback_job(&claimed, "capacity-worker")
            .unwrap();
        index += 1;
    }
}

fn minimum_valid_store_entries() -> usize {
    bm_core::memory::MAX_EVIDENCE_DOCUMENT_FACET_LEXICAL_TERMS
        + bm_core::memory::MAX_GOVERNED_EVIDENCE_DOCUMENT_CHUNKS
        + 1
}

#[test]
fn production_promotion_source_cas_rejects_withdrawal_without_any_partial_commit() {
    let config = StoreBackendConfig::in_memory(ProfileId::native_dev_full().unwrap()).unwrap();
    let (platform, memory, input) = fixture(config);
    memory
        .request_transcript_lifecycle(crate::MemoryTranscriptLifecycleRequest {
            memory_space_id: memory.memory_space_id().into(),
            channel_id: "sdk.direct".into(),
            conversation_id: "atomic-promotion-chat".into(),
            turn_id: Some("first-source".into()),
            transition: bm_core::memory::TranscriptLifecycleTransition::DeleteRaw,
            reason: "synthetic source CAS race".into(),
        })
        .unwrap();
    let before = platform.export_store_snapshot().unwrap();
    assert!(complete(&platform, &memory, input).is_err());
    assert_eq!(
        platform.export_store_snapshot().unwrap(),
        before,
        "source drift rejects Runtime/material/head/manifest/ledger/receipt/audit/event together"
    );
}

#[test]
#[cfg(feature = "sqlite-store")]
fn production_promotion_completion_preserves_sqlite_closure_across_turn_times() {
    let root = std::env::temp_dir().join(format!(
        "bm-embedded-promotion-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let (platform, memory, input) = fixture_at_times(
        StoreBackendConfig::sqlite(
            root.join("synthetic.db"),
            ProfileId::native_dev_full().unwrap(),
        )
        .unwrap(),
        1_800_000_000,
        1_800_000_002,
    );
    complete(&platform, &memory, input)
        .expect("real SQLite promotion post-image across turn times");
    drop(memory);
    drop(platform);
    StorePlatform::open(
        StoreBackendConfig::sqlite(
            root.join("synthetic.db"),
            ProfileId::native_dev_full().unwrap(),
        )
        .unwrap(),
    )
    .unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn pfi2_store_rejects_resealed_terminal_skill_resurrection() {
    use crate::runtime::recall_store::{
        RUNTIME_SKILL_RECORD_NAMESPACE as OWNER, RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE as MANIFEST,
    };
    use bm_core::skills::{
        RuntimeSkillAvailability, RuntimeSkillLifecycleState, RuntimeSkillOwnerBinding,
        RuntimeSkillOwnerRecord, RuntimeSkillScopeManifest,
    };
    let root = std::env::temp_dir().join(format!(
        "bm-pfi2-terminal-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    for (backend, primitive) in ["memory"]
        .into_iter()
        .chain(cfg!(feature = "sqlite-store").then_some("sqlite"))
        .flat_map(|backend| [false, true].map(|primitive| (backend, primitive)))
    {
        let profile = ProfileId::native_dev_full().unwrap();
        let config = match backend {
            "memory" => StoreBackendConfig::in_memory(profile).unwrap(),
            "sqlite" => {
                StoreBackendConfig::sqlite(root.join(format!("sqlite-{primitive}.db")), profile)
                    .unwrap()
            }
            _ => unreachable!(),
        };
        let (platform, memory, input) = fixture(config.clone());
        let scope = RuntimeSkillOwningScope::Subject {
            mounted_subject_id: memory.subject_id().into(),
        };
        if primitive {
            memory.seed_runtime_skills_for_replay(vec![crate::GovernedRuntimeSkillWriteInput {
                    write: bm_core::skills::RuntimeSkillWrite { name: "runtime_skill__terminal_primitive".into(), title: "Terminal primitive fixture".into(),
                        topic: "archive workflow".into(), summary: "Synthetic standalone skill".into(),
                        content: "1. Inspect archive entries\n2. Extract the selected entries\n3. Verify extracted output".into(),
                        citations: vec!["synthetic-only".into()], source_chat_id: Some(memory.scope().chat_id.clone()), observed_at: 1_800_000_000 },
                    creation_ref: bm_core::skills::RuntimeSkillCreationRef::ReplayPromotion { candidate_ref: "synthetic-static".into(),
                        verification_receipt_digest: format!("sha256:{}", "0".repeat(64)) }, privacy_class: MemoryPrivacyClass::SharedWithSubject,
                }], scope.clone()).unwrap();
        } else {
            complete(&platform, &memory, input).unwrap();
        }
        let positive = memory
            .list_runtime_skills(crate::RuntimeSkillListRequest {
                owning_scope: scope.clone(),
                query: None,
                include_disabled: true,
                include_retired: true,
                limit: 10,
            })
            .unwrap();
        assert!(!positive.skills.is_empty());
        memory
            .retire_runtime_skill(crate::RuntimeSkillRetireRequest {
                locator: positive.skills[0].locator.clone(),
                observed_at: 1_800_000_100,
            })
            .unwrap();
        let (owner_key, owner_value) = platform.read_json_namespace(OWNER).unwrap().pop().unwrap();
        let old: RuntimeSkillOwnerRecord = serde_json::from_value(owner_value.clone()).unwrap();
        assert_eq!(old.lifecycle.state, RuntimeSkillLifecycleState::Retired);
        let (manifest_key, manifest_value) = platform
            .read_json_namespace(MANIFEST)
            .unwrap()
            .pop()
            .unwrap();
        let manifest: RuntimeSkillScopeManifest =
            serde_json::from_value(manifest_value.clone()).unwrap();
        let mut forged = old.clone();
        forged.owner_revision += 1;
        forged.lifecycle.updated_at += 1;
        forged.lifecycle.lineage.predecessor =
            Some(RuntimeSkillOwnerBinding::from_record(&old).unwrap());
        forged.lifecycle.state = RuntimeSkillLifecycleState::Active;
        forged.lifecycle.availability = RuntimeSkillAvailability::Enabled;
        forged.content_digest = forged.canonical_content_digest().unwrap();
        assert!(
            forged.validate_contract().accepted,
            "the attack has a valid standalone post-image"
        );
        let next_manifest = RuntimeSkillScopeManifest::build(
            manifest.revision + 1,
            memory.memory_space_id(),
            scope,
            [RuntimeSkillOwnerBinding::from_record(&forged).unwrap()],
            16,
        )
        .unwrap();
        let docs = [
            (
                OWNER.to_string(),
                owner_key,
                owner_value,
                serde_json::to_value(&forged).unwrap(),
            ),
            (
                MANIFEST.to_string(),
                manifest_key,
                manifest_value,
                serde_json::to_value(next_manifest).unwrap(),
            ),
        ];
        let conditions = docs
            .iter()
            .map(
                |(ns, key, old_val, _)| crate::storage::types::Precondition::JsonExact {
                    namespace: ns.clone(),
                    key: key.clone(),
                    expected: old_val.clone(),
                },
            )
            .collect::<Vec<_>>();
        let mutations = docs
            .iter()
            .map(
                |(ns, key, _, new_val)| crate::storage::types::Mutation::PutJson {
                    namespace: ns.clone(),
                    key: key.clone(),
                    value: new_val.clone(),
                },
            )
            .collect::<Vec<_>>();
        let before = platform.export_store_snapshot().unwrap();
        let mut gplan = crate::runtime::scoped_adapters::governed_commit::GovernedMutationPlan::new(
            if primitive {
                format!("primitive-resurrection-{backend}")
            } else {
                format!("forged-resurrection-{backend}")
            },
            "runtime_skill.control",
            memory.memory_write_transaction_scope(),
        );
        gplan.preconditions = conditions;
        gplan.mutations = mutations;
        gplan.runtime_budget = Some(memory.runtime_budget());
        gplan.timestamp_unix_secs = Some(forged.lifecycle.updated_at);
        let rejected = platform.commit_governed_mutation_plan(gplan).is_err();
        assert!(rejected, "{backend}/primitive={primitive}: standalone-valid terminal resurrection must fail in the actual Store transaction");
        assert_eq!(
            platform.export_store_snapshot().unwrap(),
            before,
            "owner/manifest/fence/jobs/events must all remain unchanged"
        );
        drop(memory);
        drop(platform);
        if backend != "memory" {
            let reopened = StorePlatform::open(config).unwrap();
            assert_eq!(
                reopened.read_json_namespace(OWNER).unwrap()[0].1,
                serde_json::to_value(old).unwrap()
            );
        }
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn production_promotion_rejects_missing_or_forged_source_authority_without_writes() {
    let (platform, memory, input) =
        fixture(StoreBackendConfig::in_memory(ProfileId::native_dev_full().unwrap()).unwrap());
    for corruption in ["missing-source-cas", "generic-kind", "rebound-source-job"] {
        let mut bad = input.clone();
        if corruption == "missing-source-cas" {
            bad.experience_preconditions.retain(|condition| !matches!(condition,
                    crate::storage::types::Precondition::JsonExact { namespace, expected, .. } if namespace == crate::storage::schema::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE && expected["turn_id"] == "first-source"));
        } else {
            for mutation in &mut bad.experience_mutations {
                let crate::storage::types::Mutation::PutJson {
                    namespace, value, ..
                } = mutation
                else {
                    continue;
                };
                if namespace != crate::runtime::recall_store::RUNTIME_SKILL_RECORD_NAMESPACE {
                    continue;
                }
                let original: RuntimeSkillOwnerRecord =
                    serde_json::from_value(value.clone()).unwrap();
                let mut intrinsic = original.intrinsic_contract.clone();
                if corruption == "generic-kind" {
                    intrinsic.evidence_bindings[0].kind =
                        RuntimeSkillEvidenceKind::GovernedEvidence;
                } else {
                    intrinsic.evidence_bindings[0].safe_ref =
                        format!("procedural_feedback_job:sha256:{}", "f".repeat(64));
                }
                let forged = RuntimeSkillOwnerRecord::build(
                    &original.memory_space_id,
                    original.owning_scope,
                    original.creation_ref,
                    original.owner_revision,
                    intrinsic,
                    original.procedural_content,
                    original.lifecycle,
                    original.privacy_class,
                )
                .unwrap();
                for binding in &mut bad.applied_owner_bindings {
                    if let bm_core::memory::ProceduralAppliedOwnerBindingV1::RuntimeSkill {
                        binding,
                    } = binding
                    {
                        *binding = RuntimeSkillOwnerBinding::from_record(&forged).unwrap();
                    }
                }
                *value = serde_json::to_value(forged).unwrap();
            }
        }
        let before = platform.export_store_snapshot().unwrap();
        assert!(
            complete(&platform, &memory, bad).is_err(),
            "{corruption} must fail actual Store completion admission"
        );
        assert_eq!(
            platform.export_store_snapshot().unwrap(),
            before,
            "{corruption} must have no partial writes"
        );
    }
    complete(&platform, &memory, input).unwrap();
    assert!(
        !platform
            .read_json_namespace(crate::runtime::recall_store::RUNTIME_SKILL_RECORD_NAMESPACE)
            .unwrap()
            .is_empty(),
        "the unchanged real promotion plan is a nonempty committed positive control"
    );
}

#[test]
fn procedural_ledger_reads_reject_current_request_key_and_byte_budget_overruns() {
    use bm_core::budget::{
        compile_nonproduction_runtime_budget, NonproductionRuntimeBudgetLimits, RuntimeBudgetInput,
    };
    let (platform, memory, input) =
        fixture(StoreBackendConfig::in_memory(ProfileId::native_dev_full().unwrap()).unwrap());
    complete(&platform, &memory, input).unwrap();
    fill_with_durable_observation_jobs(&platform, &memory, minimum_valid_store_entries() + 1, 0);
    let report = memory.runtime_budget();
    let ledger_keys = platform
        .export_store_snapshot()
        .unwrap()
        .json
        .remove(crate::runtime::recall_store::PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE)
        .map(|entries| entries.into_keys().collect::<Vec<_>>())
        .unwrap_or_default();
    let positive = platform
        .read_procedural_application_ledgers_with_runtime_budget(&report, &ledger_keys)
        .unwrap();
    assert!(
        positive.len() >= 2,
        "real accepted production ledgers are present"
    );
    for limited_by in ["keys", "bytes"] {
        let mut capacity = report.store_budget;
        if limited_by == "keys" {
            capacity.kv_max_entries = minimum_valid_store_entries();
        } else {
            capacity.snapshot_max_bytes = 2;
        }
        let limited = compile_nonproduction_runtime_budget(
            RuntimeBudgetInput {
                profile: report.profile,
                resource_snapshot: report.resource_snapshot.clone(),
                static_platform_manifest: report.static_platform_manifest.clone(),
                provider_model_context_limit: report.provider_model_context_limit.clone(),
            },
            NonproductionRuntimeBudgetLimits::new()
                .try_with_store_budget_limit(capacity)
                .unwrap(),
        )
        .unwrap();
        let result = platform
            .read_procedural_application_ledgers_with_runtime_budget(&limited, &ledger_keys);
        assert!(
            result.is_err(),
            "{limited_by} request limit must reject before returning excess ledger material"
        );
        assert_eq!(result.unwrap_err().stage(), "store_budget_exceeded");
    }
}

fn open_at_sqlite_watermark(config: StoreBackendConfig) -> StorePlatform {
    use bm_core::resource::{
        HostRuntimeResourceProbe, RuntimeResourceObservation, RuntimeResourceProbe,
    };
    struct FullVolume(HostRuntimeResourceProbe);
    impl RuntimeResourceProbe for FullVolume {
        fn probe(&self, now: u64) -> bm_core::Result<RuntimeResourceObservation> {
            let mut sample = self.0.probe(now)?;
            sample.storage_total_bytes = Some(16 * 1024 * 1024);
            sample.storage_available_bytes = Some(8 * 1024 * 1024);
            Ok(sample)
        }
    }
    let host =
        HostRuntimeResourceProbe::for_persistent_filesystem(config.data_path.as_ref().unwrap())
            .unwrap();
    StorePlatform::open_with_firmware_resource_probe(config, Some(Arc::new(FullVolume(host))))
        .unwrap()
}

#[test]
#[cfg(feature = "sqlite-store")]
fn production_promotion_completion_budget_failure_is_atomic_and_recoverable() {
    let root = std::env::temp_dir().join(format!(
        "bm-promotion-budget-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let config =
        StoreBackendConfig::sqlite(root.join("store.db"), ProfileId::native_dev_full().unwrap())
            .unwrap();
    let (platform, memory, input) = fixture(config.clone());
    fill_with_durable_observation_jobs(&platform, &memory, 0, minimum_valid_store_entries());
    // Filling is a real mutation of the shared experience manifest. Replan
    // the same leased job against that state so this test reaches capacity,
    // not an unrelated stale-manifest CAS rejection.
    let job = platform
        .procedural_store()
        .read_job(&input.job_id)
        .unwrap()
        .unwrap();
    let input = completion_input(&platform, &memory, &job);
    let scope = memory.memory_write_transaction_scope();
    drop(memory);
    drop(platform);
    let limited = open_at_sqlite_watermark(config.clone());
    let before_commit = limited.export_store_snapshot().unwrap();
    // Pin the complete domain image before the attempted write.
    let limited_budget = limited.current_runtime_budget(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs(),
    );
    let error =
        complete_procedural_feedback_job(limited.storage(), &scope, &limited_budget, input.clone())
            .unwrap_err();
    assert_eq!(
        error.stage(),
        crate::storage::error::STORE_MEDIUM_CAPACITY_STAGE,
        "actual post-image capacity must reject this otherwise valid plan: {error}"
    );
    let after_rejection = limited.export_store_snapshot().unwrap();
    assert!(
        before_commit == after_rejection,
        "budget-rejected completion changed Store data, events or metadata"
    );
    drop(limited);
    let restored = StorePlatform::open(config).unwrap();
    let budget = restored.current_runtime_budget(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs(),
    );
    complete_procedural_feedback_job(restored.storage(), &scope, &budget, input).unwrap();
    assert!(!restored
        .read_json_namespace(crate::runtime::recall_store::RUNTIME_SKILL_RECORD_NAMESPACE)
        .unwrap()
        .is_empty());
    drop(restored);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
#[cfg(feature = "sqlite-store")]
fn pfi2_real_sqlite_writer_lock_remains_retryable_without_partial_completion() {
    let root = std::env::temp_dir().join(format!(
        "bm-pfi2-busy-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let database = root.join("synthetic.db");
    let config = StoreBackendConfig::sqlite(&database, ProfileId::native_dev_full().unwrap())
        .unwrap()
        .with_lock_timeout(std::time::Duration::from_millis(40));
    let (platform, memory, input) = fixture(config);
    let before = platform.export_store_snapshot().unwrap();
    let contender = rusqlite::Connection::open(&database).unwrap();
    contender.execute_batch("BEGIN IMMEDIATE").unwrap();
    let error = complete(&platform, &memory, input.clone()).unwrap_err();
    assert_eq!(error.stage(), "store_transaction_busy");
    let safe = crate::ProceduralLearningSdkError::from_owner_error(
        crate::ProceduralLearningSdkOperation::ApplyFeedback,
        &error,
    );
    assert_eq!(
        safe.key,
        crate::ProceduralLearningErrorKeyV1::StoreUnavailable
    );
    assert_eq!(
        safe.disposition,
        crate::ProceduralLearningSdkErrorDisposition::StoreCommitRejected
    );
    assert!(std::error::Error::source(&safe).is_none());
    contender.execute_batch("ROLLBACK").unwrap();
    assert!(
        platform.export_store_snapshot().unwrap() == before,
        "busy completion changed durable state"
    );
    complete(&platform, &memory, input).unwrap();
    assert!(!platform
        .read_json_namespace(crate::runtime::recall_store::RUNTIME_SKILL_RECORD_NAMESPACE)
        .unwrap()
        .is_empty());
    drop(contender);
    drop(memory);
    drop(platform);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn pfi2_real_capacity_exhaustion_blocks_worker_until_explicit_reopen_resume() {
    use bm_core::memory::{ProceduralFeedbackErrorClassV1, ProceduralFeedbackJobStatusV1};
    struct NoProvider;
    impl crate::GovernanceExecutionPort for NoProvider {
        fn execute(
            &mut self,
            _: &crate::AuthorizedGovernanceEnvelope,
            _: &crate::ImmutableGovernanceExecutionBinding,
            _: &crate::GovernanceEgressAuthority,
            _: &mut dyn crate::GovernanceExecutionOperation,
        ) -> std::result::Result<(), crate::GovernanceExecutionPortFailure> {
            panic!("synthetic reconciliation must not invoke Provider")
        }
    }
    let root = std::env::temp_dir().join(format!(
        "bm-pfi2-real-capacity-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let build = |platform: &StorePlatform, governor: bool| {
        let mut scoped =
            SubjectScopedRuntime::single_agent_default("atomic-owner", "atomic-agent", None)
                .unwrap();
        if governor {
            scoped.actor_subject_id = bm_core::memory::system_governor_subject_id("atomic-owner");
        }
        MemoryRuntime::builder()
            .identity(MemoryIdentity::new("atomic-agent", "atomic-owner").unwrap())
            .scope(MemoryScope::new("sdk.direct", "atomic-promotion-chat").unwrap())
            .scoped_runtime(scoped)
            .store(crate::MemoryStoreHandle::from_platform(platform.clone()))
            .clock(Arc::new(Clock))
            .capability_policy(MemoryCapabilityPolicy::strict_profile())
            .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
            .agent_tool_registry(registry())
            .build()
            .unwrap()
    };
    for backend in ["memory"]
        .into_iter()
        .chain(cfg!(feature = "sqlite-store").then_some("sqlite"))
    {
        let profile = ProfileId::native_dev_full().unwrap();
        let config = match backend {
            "memory" => StoreBackendConfig::in_memory(profile).unwrap(),
            "sqlite" => StoreBackendConfig::sqlite(root.join("sqlite.db"), profile).unwrap(),
            _ => unreachable!(),
        };
        let (platform, memory, input) = fixture(config.clone());
        complete(&platform, &memory, input).unwrap();
        assert!(!platform
            .read_json_namespace(crate::runtime::recall_store::RUNTIME_SKILL_RECORD_NAMESPACE)
            .unwrap()
            .is_empty());
        fill_with_durable_observation_jobs(
            &platform,
            &memory,
            0,
            minimum_valid_store_entries() + 16,
        );
        memory
            .request_transcript_lifecycle(crate::MemoryTranscriptLifecycleRequest {
                memory_space_id: memory.memory_space_id().into(),
                channel_id: "sdk.direct".into(),
                conversation_id: "atomic-promotion-chat".into(),
                turn_id: Some("first-source".into()),
                transition: bm_core::memory::TranscriptLifecycleTransition::DeleteRaw,
                reason: "synthetic capacity source withdrawal".into(),
            })
            .unwrap();
        let snapshot = platform.export_store_snapshot().unwrap();
        let mut capacity = memory.runtime_budget().store_budget;
        let subjects = memory.subject_registry().clone();
        drop(memory);
        drop(platform);
        if backend == "sqlite" {
            let limited = open_at_sqlite_watermark(config.clone());
            let runtime = Arc::new(build(&limited, false));
            let engine = crate::MemoryLearningEngine::attach(runtime.clone()).unwrap();
            let before = limited.export_store_snapshot().unwrap();
            let error = engine
                .run_due_cycle(
                    crate::MemoryLearningCycleRequest {
                        lease_owner: "actual-capacity-worker".into(),
                        lease_duration_secs: 60,
                    },
                    &mut NoProvider,
                )
                .unwrap_err();
            let typed = crate::ProceduralLearningSdkError::from_owner_error(
                crate::ProceduralLearningSdkOperation::ApplyFeedback,
                &error,
            );
            assert_eq!(
                typed.disposition,
                crate::ProceduralLearningSdkErrorDisposition::CapacityRejected,
                "{error:?}"
            );
            assert_eq!(
                limited.export_store_snapshot().unwrap(),
                before,
                "physical watermark refused even the lease write"
            );
            drop(engine);
            drop(runtime);
            drop(limited);
            let reopened = StorePlatform::open(config).unwrap();
            let ready =
                crate::MemoryLearningEngine::attach(Arc::new(build(&reopened, false))).unwrap();
            let resumed = *ready
                .run_due_cycle(
                    crate::MemoryLearningCycleRequest {
                        lease_owner: "restored-medium".into(),
                        lease_duration_secs: 60,
                    },
                    &mut NoProvider,
                )
                .unwrap()
                .outcome;
            assert!(
                matches!(
                    resumed,
                    crate::MemoryLearningCycleOutcome::ProceduralReconciliation(_)
                ),
                "{resumed:?}"
            );
            continue;
        }
        // The replay snapshot excludes the local root and directory. Count the full
        // physical image so the first additional KV entry still exceeds capacity.
        let entry_count: usize = snapshot
            .json
            .values()
            .map(std::collections::BTreeMap::len)
            .sum::<usize>()
            + snapshot
                .blobs
                .values()
                .map(std::collections::BTreeMap::len)
                .sum::<usize>();
        // Clean Store v37 `export_store_snapshot` already includes the full physical KV image,
        // so `kv_max_entries = entry_count` ensures the very first additional KV entry exceeds capacity.
        capacity.kv_max_entries = entry_count;
        let limited_config = config
            .clone()
            .try_with_nonproduction_store_budget_limit(capacity)
            .unwrap();
        let limited = StorePlatform::open(limited_config.clone()).unwrap();
        limited
            .initialize_subject_registry(subjects.clone())
            .unwrap();
        limited.import_store_snapshot(&snapshot).unwrap();
        let runtime = Arc::new(build(&limited, false));
        let engine = crate::MemoryLearningEngine::attach(runtime.clone()).unwrap();
        let before = limited.export_store_snapshot().unwrap();
        let outcome = *engine
            .run_due_cycle(
                crate::MemoryLearningCycleRequest {
                    lease_owner: "actual-capacity-worker".into(),
                    lease_duration_secs: 60,
                },
                &mut NoProvider,
            )
            .unwrap()
            .outcome;
        let crate::MemoryLearningCycleOutcome::ProceduralBlocked(report) = outcome else {
            panic!("{backend}: actual Store capacity must block official worker: {outcome:?}");
        };
        assert_eq!(
            report.job.status,
            ProceduralFeedbackJobStatusV1::BlockedCapacity
        );
        assert_eq!(
            report.job.last_error_class,
            Some(ProceduralFeedbackErrorClassV1::BudgetExceeded)
        );
        let after = limited.export_store_snapshot().unwrap();
        let stable = |snapshot: &crate::StoreSnapshot| {
            snapshot
                .json
                .iter()
                .filter(|(namespace, _)| {
                    !matches!(
                        namespace.as_str(),
                        crate::runtime::recall_store::PROCEDURAL_FEEDBACK_JOB_NAMESPACE
                            | crate::runtime::recall_store::PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE
                    )
                })
                .map(|(ns, entries)| (ns.clone(), entries.clone()))
                .collect::<Vec<_>>()
        };
        assert!(
            stable(&after) == stable(&before),
            "failed page cannot publish assets/material/manifest/receipt/audit"
        );
        assert_eq!(after.blobs, before.blobs);
        assert!(!runtime
            .discover_procedural_feedback_jobs(runtime.governance_now_secs())
            .unwrap()
            .due
            .is_some_and(|job| job.job_id == report.job.job_id));
        drop(engine);
        drop(runtime);
        drop(limited);
        let reopened = StorePlatform::open(limited_config).unwrap();
        reopened
            .initialize_subject_registry(subjects.clone())
            .unwrap();
        reopened.import_store_snapshot(&after).unwrap();
        let blocked_runtime = build(&reopened, false);
        drop(report);
        let status = blocked_runtime
            .procedural_reconciliation_status(crate::MemoryProceduralReconciliationStatusRequest {
                authority: blocked_runtime
                    .learning_attachment_status_authority()
                    .unwrap(),
            })
            .unwrap();
        assert_eq!(
            status.read_availability,
            bm_core::memory::ProceduralLearningReadAvailabilityV1::Blocked
        );
        let recovery = status
            .recovery
            .expect("fresh public discovery of durable capacity block");
        assert!(!blocked_runtime
            .discover_procedural_feedback_jobs(blocked_runtime.governance_now_secs())
            .unwrap()
            .due
            .is_some_and(|job| job.job_id == recovery.job_id));
        let retained = reopened.export_store_snapshot().unwrap();
        drop(blocked_runtime);
        drop(reopened);
        let restored = StorePlatform::open(config).unwrap();
        restored.initialize_subject_registry(subjects).unwrap();
        restored.import_store_snapshot(&retained).unwrap();
        let governor = build(&restored, true);
        governor
            .resume_procedural_reconciliation(crate::MemoryProceduralReconciliationResumeRequest {
                operation_id: "capacity-expanded-explicit-resume".into(),
                job_id: recovery.job_id.clone(),
                expected_state_revision: recovery.expected_state_revision,
            })
            .unwrap();
        let runtime = Arc::new(build(&restored, false));
        let engine = crate::MemoryLearningEngine::attach(runtime.clone()).unwrap();
        let mut completed = false;
        for _ in 0..128 {
            // Exercise capacity recovery with a fresh resource observation at
            // each synthetic host scheduling boundary. Keep the real Store
            // budget and all transaction TTL/authority checks unchanged.
            runtime.refresh_runtime_resource_snapshot().unwrap();
            match *engine
                .run_due_cycle(
                    crate::MemoryLearningCycleRequest {
                        lease_owner: "capacity-restored-worker".into(),
                        lease_duration_secs: 60,
                    },
                    &mut NoProvider,
                )
                .unwrap()
                .outcome
            {
                crate::MemoryLearningCycleOutcome::ProceduralReconciliation(page) => {
                    assert_eq!(page.job.job_id, recovery.job_id);
                    if page.completed {
                        completed = true;
                        break;
                    }
                }
                crate::MemoryLearningCycleOutcome::Blocked(state) => {
                    assert_eq!(state.reason, "governance_execution_binding_unavailable")
                }
                other => panic!("{backend}: resumed work must finish: {other:?}"),
            }
        }
        assert!(
            completed,
            "{backend}: real capacity recovery must publish its complete inventory"
        );
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn pfi2_reconciliation_retry_exhaustion_is_a_valid_discoverable_block() {
    use crate::runtime::procedural_store::job_lifecycle::{
        claim_procedural_feedback_job, retry_procedural_feedback_job,
    };
    use bm_core::memory::{
        ProceduralFeedbackErrorClassV1, ProceduralFeedbackJobStatusV1,
        ProceduralReconciliationBlockV1,
    };
    let root = std::env::temp_dir().join(format!(
        "bm-reconciliation-dead-letter-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    for backend in ["memory"]
        .into_iter()
        .chain(cfg!(feature = "sqlite-store").then_some("sqlite"))
    {
        for class in [
            ProceduralFeedbackErrorClassV1::StoreUnavailable,
            ProceduralFeedbackErrorClassV1::CasConflict,
        ] {
            let profile = ProfileId::native_dev_full().unwrap();
            let label = format!("{backend}-{class:?}");
            let config = match backend {
                "memory" => StoreBackendConfig::in_memory(profile).unwrap(),
                _ => StoreBackendConfig::sqlite(root.join(format!("{label}.db")), profile).unwrap(),
            };
            let (mut platform, memory, input) = fixture(config.clone());
            complete(&platform, &memory, input).unwrap();
            memory
                .request_transcript_lifecycle(crate::MemoryTranscriptLifecycleRequest {
                    memory_space_id: memory.memory_space_id().into(),
                    channel_id: "sdk.direct".into(),
                    conversation_id: "atomic-promotion-chat".into(),
                    turn_id: Some("first-source".into()),
                    transition: bm_core::memory::TranscriptLifecycleTransition::DeleteRaw,
                    reason: "synthetic retry exhaustion".into(),
                })
                .unwrap();
            let mut job = *memory
                .discover_procedural_feedback_jobs(memory.governance_now_secs())
                .unwrap()
                .due
                .filter(|job| {
                    matches!(
                        job.work,
                        bm_core::memory::ProceduralLearningWorkV1::Reconcile { .. }
                    )
                })
                .unwrap();
            for _ in 0..job.max_attempts {
                let now = job.next_attempt_at.unwrap_or(job.created_at);
                let claimed = claim_procedural_feedback_job(
                    platform.storage(),
                    &memory.memory_write_transaction_scope(),
                    &memory.runtime_budget(),
                    &job.job_id,
                    "retry-exhaustion",
                    now + 60,
                    now,
                )
                .unwrap();
                job = retry_procedural_feedback_job(
                    platform.storage(),
                    &memory.memory_write_transaction_scope(),
                    &memory.runtime_budget(),
                    &job.job_id,
                    "retry-exhaustion",
                    claimed.lease_epoch,
                    class,
                    now,
                )
                .unwrap();
            }
            assert_eq!(job.status, ProceduralFeedbackJobStatusV1::DeadLetter);
            drop((job, memory));
            if backend != "memory" {
                drop(platform);
                platform = StorePlatform::open(config).unwrap();
            }
            let reopened = MemoryRuntime::builder()
                .identity(MemoryIdentity::new("atomic-agent", "atomic-owner").unwrap())
                .scope(MemoryScope::new("sdk.direct", "new-host-chat").unwrap())
                .store(crate::MemoryStoreHandle::from_platform(platform.clone()))
                .clock(Arc::new(Clock))
                .build()
                .unwrap();
            let status = reopened
                .procedural_reconciliation_status(
                    crate::MemoryProceduralReconciliationStatusRequest {
                        authority: reopened.learning_attachment_status_authority().unwrap(),
                    },
                )
                .unwrap();
            assert_eq!(
                status.read_availability,
                crate::ProceduralLearningReadAvailabilityV1::Blocked
            );
            assert_eq!(
                status.block_reason,
                Some(ProceduralReconciliationBlockV1::RepairRequired)
            );
            assert!(
                status.recovery.is_none(),
                "non-capacity dead letter is never implicitly resumable"
            );
        }
    }
    std::fs::remove_dir_all(root).unwrap();
}

fn real_failed_method_fixture() -> (
    StorePlatform,
    MemoryRuntime,
    bm_core::memory::MethodTaskContributionRefV1,
    bm_core::skills::AgentToolExperienceRevisionMaterialV4,
) {
    use crate::runtime::procedural_store::AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE;
    use crate::runtime::recall_store::PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE;
    use bm_core::memory::MethodTaskOutcomeV1;
    use bm_core::skills::{AgentToolExperienceRevisionMaterialV4, AgentToolExperienceStatus};
    let (platform, memory, second) =
        fixture(StoreBackendConfig::in_memory(ProfileId::native_dev_full().unwrap()).unwrap());
    // Select the real Candidate while it is still a trial, then retain this
    // exact adopted revision when the independently evaluated task finishes.
    let mut failure = task_request(&memory, "still-valid-failed-task");
    let key = ConversationKey::new(
        memory.memory_space_id(),
        "sdk.direct",
        "atomic-promotion-chat",
    )
    .unwrap();
    let second_turn = platform
        .transcript_store()
        .get_turn(&key, memory.subject_id(), "second-source")
        .unwrap()
        .unwrap();
    let method = second_turn
        .learning_evidence
        .as_ref()
        .unwrap()
        .method_adoptions[0]
        .method
        .clone();
    failure.learning.method_adoptions[0].method = method.clone();
    failure.learning.method_task_evaluations[0].method = method.clone();
    failure.learning.method_task_evaluations[0].outcome = MethodTaskOutcomeV1::Failed;
    complete(&platform, &memory, second).unwrap();
    assert!(platform
        .export_store_snapshot()
        .unwrap()
        .json
        .get(AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE)
        .into_iter()
        .flatten()
        .map(|(_, value)| {
            serde_json::from_value::<AgentToolExperienceRevisionMaterialV4>(value.clone()).unwrap()
        })
        .any(|material| {
            material.owner_ref == method.owner_revision.owner_ref
                && material.status == AgentToolExperienceStatus::Active
        }),
        "the failed task must evaluate the exact owner promoted by the two preceding real passed tasks");
    let original = platform
        .procedural_store()
        .read_verified_producer(
            second_turn
                .learning_evidence
                .as_ref()
                .unwrap()
                .authority
                .producer_revision()
                .unwrap(),
        )
        .unwrap();
    let mut spec = original.current.spec.clone();
    spec.binding_id = "independent-failed-task-producer".into();
    spec.principal = bm_core::memory::ProceduralProducerPrincipalV1::LocalCapability {
        capability_id: "independent-failed-task-producer".into(),
    };
    spec.source_config_ref = "independent-failed-task-producer".into();
    let governor = task_test_governor(&platform, &memory);
    let registered = governor
        .control_procedural_producer(crate::MemoryProceduralProducerControlRequest {
            operation_id: "register-independent-failed-task-producer".into(),
            spec,
            state: bm_core::memory::ProceduralProducerStateV1::Active,
            expected_revision: None,
        })
        .unwrap();
    let capability = governor
        .procedural_submission_capability(&registered.binding.revision_ref().unwrap())
        .unwrap();
    let finalized = memory
        .finalize_turn_with_procedural_evidence(&capability, failure)
        .unwrap();
    let failure_job_id = finalized.procedural_learning.job_id.unwrap();
    let claimed = memory
        .claim_due_procedural_feedback_job(&failure_job_id, "failed-task-worker", 1_800_000_060)
        .unwrap();
    memory
        .run_claimed_procedural_feedback_job(&claimed, "failed-task-worker")
        .unwrap();
    let before_reconcile = platform.export_store_snapshot().unwrap();
    let ledger: bm_core::memory::ProceduralFeedbackApplicationLedgerV3 = serde_json::from_value(
        before_reconcile
            .json
            .get(PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE)
            .and_then(|entries| entries.get(&failure_job_id))
            .expect("real failed task application was durably committed")
            .clone(),
    )
    .unwrap();
    let failed_task = ledger
        .method_task_contributions
        .iter()
        .find(|task| task.evaluation.outcome == MethodTaskOutcomeV1::Failed)
        .expect("positive control includes a real independently failed task")
        .reference()
        .unwrap();
    let material = before_reconcile
        .json
        .get(AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE)
        .into_iter()
        .flatten()
        .map(|(_, value)| {
            serde_json::from_value::<AgentToolExperienceRevisionMaterialV4>(value.clone()).unwrap()
        })
        .find(|material| {
            material.status == AgentToolExperienceStatus::Stale
                && material
                    .body
                    .method_usage_contributions()
                    .contains(&failed_task)
        })
        .expect("the real failure demotes the previously active method");
    (platform, memory, failed_task, material)
}

fn finish_actual_task_reconciliation(
    platform: &StorePlatform,
    memory: &MemoryRuntime,
) -> bm_core::memory::ProceduralFeedbackJobV2 {
    use bm_core::memory::{ProceduralFeedbackJobStatusV1, ProceduralLearningWorkV1};
    let job_id = memory
        .discover_procedural_feedback_jobs(memory.governance_now_secs())
        .unwrap()
        .due
        .filter(|job| matches!(job.work, ProceduralLearningWorkV1::Reconcile { .. }))
        .unwrap()
        .job_id;
    for _ in 0..64 {
        let job = platform
            .procedural_store()
            .read_job(&job_id)
            .unwrap()
            .unwrap();
        if job.status == ProceduralFeedbackJobStatusV1::Succeeded {
            return job;
        }
        let claimed = memory
            .claim_due_procedural_feedback_job(&job_id, "real-reconcile-worker", 1_800_000_060)
            .unwrap();
        memory
            .run_claimed_procedural_reconciliation_job(&claimed, "real-reconcile-worker")
            .unwrap();
    }
    panic!("bounded real reconciliation must complete");
}

#[test]
fn reconciliation_cannot_forge_withdrawal_of_a_still_valid_failed_task() {
    use crate::runtime::procedural_store::method_reconciliation::reconciliation_method_preconditions_in_snapshot;
    use bm_core::memory::{ProceduralAppliedOwnerBindingV1, ProceduralLearningWorkV1};
    let (platform, memory, failed_task, material) = real_failed_method_fixture();
    let key = ConversationKey::new(
        memory.memory_space_id(),
        "sdk.direct",
        "atomic-promotion-chat",
    )
    .unwrap();
    let first_turn = platform
        .transcript_store()
        .get_turn(&key, memory.subject_id(), "first-source")
        .unwrap()
        .unwrap();
    let producer = platform
        .procedural_store()
        .read_verified_producer(
            first_turn
                .learning_evidence
                .as_ref()
                .unwrap()
                .authority
                .producer_revision()
                .unwrap(),
        )
        .unwrap();
    task_test_governor(&platform, &memory)
        .control_procedural_producer(crate::MemoryProceduralProducerControlRequest {
            operation_id: "withdraw-passed-task-producer-only".into(),
            spec: producer.current.spec.clone(),
            state: bm_core::memory::ProceduralProducerStateV1::Revoked,
            expected_revision: Some(producer.current.revision_ref().unwrap()),
        })
        .unwrap();
    let completed = finish_actual_task_reconciliation(&platform, &memory);
    let work = match &completed.work {
        ProceduralLearningWorkV1::Reconcile { source } => source,
        _ => unreachable!(),
    };
    let checkpoint = completed.checkpoint.as_ref().unwrap();
    // Exercise the same factual validator that the locked Store publication
    // uses. The unmodified official checkpoint is a nonempty positive control.
    platform
        .storage()
        .with_snapshot(|snap| {
            reconciliation_method_preconditions_in_snapshot(
                snap,
                &work.scope,
                checkpoint,
                &[],
                &[],
                platform.capacity(),
            )
        })
        .unwrap();
    let mut forged = checkpoint.clone();
    let proof = forged
        .verified_owners
        .iter_mut()
        .find(|proof| {
            proof.binding
                == (ProceduralAppliedOwnerBindingV1::AgentToolExperience {
                    owner_revision: material.owner_revision_ref(),
                    content_digest: material.content_digest.clone(),
                })
        })
        .expect("the official reconciliation certifies this exact retained revision");
    assert!(
        !proof.withdrawn_task_refs.is_empty(),
        "the other real passed source was withdrawn"
    );
    assert!(
        !proof.withdrawn_task_refs.contains(&failed_task),
        "the failed source is still valid"
    );
    proof.withdrawn_task_refs.push(failed_task);
    proof
        .withdrawn_task_refs
        .compact_sort_by(|left, right| left.contribution_id.cmp(&right.contribution_id));
    forged.content_digest = forged.canonical_digest().unwrap();
    forged.validate_for(work).unwrap();
    let before = platform.export_store_snapshot().unwrap();
    let error = platform
        .storage()
        .with_snapshot(|snap| {
            reconciliation_method_preconditions_in_snapshot(
                snap,
                &work.scope,
                &forged,
                &[],
                &[],
                platform.capacity(),
            )
        })
        .expect_err("a canonical resealed proof cannot erase a still-valid failed task");
    assert_eq!(error.stage(), "method_reconciliation_proof");
    assert_eq!(
        platform.export_store_snapshot().unwrap(),
        before,
        "forged task withdrawal changes nothing"
    );
}

#[test]
fn declaration_claim_narrowing_cannot_withdraw_a_valid_failed_task() {
    use bm_core::memory::{ProceduralAppliedOwnerBindingV1, ProceduralProducerStateV1};
    let (platform, memory, failed_task, material) = real_failed_method_fixture();
    let snapshot = platform.export_store_snapshot().unwrap();
    let ledger: bm_core::memory::ProceduralFeedbackApplicationLedgerV3 = serde_json::from_value(
        snapshot
            .json
            .get(crate::runtime::recall_store::PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE)
            .and_then(|entries| entries.get(&failed_task.source_job_id))
            .unwrap()
            .clone(),
    )
    .unwrap();
    let task = ledger
        .method_task_contributions
        .iter()
        .find(|task| task.contribution_id == failed_task.contribution_id)
        .unwrap();
    let producer = platform
        .procedural_store()
        .read_verified_producer(&task.producer)
        .unwrap();
    let mut spec = producer.current.spec.clone();
    assert!(
        spec.claims.method_declarations
            && spec.claims.method_adoptions
            && spec.claims.method_task_evaluations
            && spec.claims.execution_facts
    );
    spec.claims.method_declarations = false;
    let mut scoped = memory.scoped_runtime().clone();
    scoped.actor_subject_id = memory
        .subject_registry()
        .system_governor()
        .unwrap()
        .subject_id
        .clone();
    let governor = MemoryRuntime::builder()
        .identity(memory.identity().clone())
        .scope(memory.scope().clone())
        .store(crate::MemoryStoreHandle::from_platform(platform.clone()))
        .clock(Arc::new(Clock))
        .subject_registry(memory.subject_registry().clone())
        .scoped_runtime(scoped)
        .agent_tool_registry(registry())
        .capability_policy(MemoryCapabilityPolicy::strict_profile())
        .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
        .build()
        .unwrap();
    governor
        .control_procedural_producer(crate::MemoryProceduralProducerControlRequest {
            operation_id: "narrow-only-method-declarations".into(),
            spec,
            state: ProceduralProducerStateV1::Active,
            expected_revision: Some(producer.current.revision_ref().unwrap()),
        })
        .unwrap();
    let completed = finish_actual_task_reconciliation(&platform, &memory);
    let proof = completed
        .checkpoint
        .as_ref()
        .unwrap()
        .verified_owners
        .iter()
        .find(|proof| {
            proof.binding
                == (ProceduralAppliedOwnerBindingV1::AgentToolExperience {
                    owner_revision: material.owner_revision_ref(),
                    content_digest: material.content_digest.clone(),
                })
        })
        .expect("official reconciliation has the exact retained failed method");
    assert!(!proof.withdrawn_task_refs.contains(&failed_task),
        "withdrawing declaration authority must not erase a still-authorized failed adoption/evaluation from the same actual turn");
    let current = platform
        .procedural_store()
        .read_verified_producer(&task.producer)
        .unwrap();
    let mut spec = current.current.spec.clone();
    spec.claims.method_task_evaluations = false;
    spec.method_evaluators.clear();
    governor
        .control_procedural_producer(crate::MemoryProceduralProducerControlRequest {
            operation_id: "withdraw-actual-task-evaluator-authority".into(),
            spec,
            state: ProceduralProducerStateV1::Active,
            expected_revision: Some(current.current.revision_ref().unwrap()),
        })
        .unwrap();
    let completed = finish_actual_task_reconciliation(&platform, &memory);
    let proof = completed
        .checkpoint
        .as_ref()
        .unwrap()
        .verified_owners
        .iter()
        .find(|proof| {
            proof.binding
                == (ProceduralAppliedOwnerBindingV1::AgentToolExperience {
                    owner_revision: material.owner_revision_ref(),
                    content_digest: material.content_digest.clone(),
                })
        })
        .unwrap();
    assert!(proof.withdrawn_task_refs.contains(&failed_task),
        "withdrawing the actual evaluator authority must withdraw that task, unlike unrelated declaration narrowing");
}
