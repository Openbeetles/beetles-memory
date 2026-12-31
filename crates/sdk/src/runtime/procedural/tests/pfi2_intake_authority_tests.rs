#[allow(unused_imports)]
use bm_core::compact_runtime::CompactBTreeExt;

use super::*;

use bm_core::memory::*;

struct Clock;

impl crate::MemoryClock for Clock {
    fn now_secs(&self) -> u64 {
        1_800_000_000
    }
}

fn registry() -> AgentToolRegistrySnapshot {
    AgentToolRegistrySnapshot::compact(
        "pfi2-tools",
        "host",
        vec![bm_core::skills::AgentToolDescriptor::compact(
            "extract", "Extract", "schema-a",
        )],
        1_800_000_000,
    )
}

fn runtime(platform: &StorePlatform, actor: &str) -> MemoryRuntime {
    runtime_with_graph(platform, actor, None)
}

fn runtime_with_graph(
    platform: &StorePlatform,
    actor: &str,
    graph: Option<SubjectRelationshipGraph>,
) -> MemoryRuntime {
    runtime_in_chat(platform, actor, graph, "pfi2-chat")
}

fn runtime_in_chat(
    platform: &StorePlatform,
    actor: &str,
    graph: Option<SubjectRelationshipGraph>,
    chat: &str,
) -> MemoryRuntime {
    runtime_in_channel_and_chat(platform, actor, graph, "sdk.direct", chat)
}

fn runtime_in_channel_and_chat(
    platform: &StorePlatform,
    actor: &str,
    graph: Option<SubjectRelationshipGraph>,
    channel: &str,
    chat: &str,
) -> MemoryRuntime {
    let mut scope =
        SubjectScopedRuntime::single_agent_default("pfi2-owner", "pfi2-agent", None).unwrap();
    scope.actor_subject_id = actor.into();
    let mut builder = MemoryRuntime::builder()
        .identity(MemoryIdentity::new("pfi2-agent", "pfi2-owner").unwrap())
        .scope(MemoryScope::new(channel, chat).unwrap())
        .scoped_runtime(scope)
        .store(crate::MemoryStoreHandle::from_platform(platform.clone()))
        .clock(Arc::new(Clock))
        .capability_policy(MemoryCapabilityPolicy::strict_profile())
        .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
        .space_knowledge_write_allowed(true)
        .agent_tool_registry(registry());
    if let Some(graph) = graph {
        builder = builder.subject_relationship_graph(graph);
    }
    builder.build().unwrap()
}

fn platform() -> StorePlatform {
    #[cfg(target_os = "macos")]
    let profile = ProfileId::DesktopMacosEmbeddedSdk;
    #[cfg(target_os = "linux")]
    let profile = ProfileId::DesktopLinuxEmbeddedSdk;
    #[cfg(target_os = "windows")]
    let profile = ProfileId::DesktopWindowsEmbeddedSdk;
    StorePlatform::open(crate::StoreBackendConfig::in_memory(profile).unwrap()).unwrap()
}

fn intake_scope(
    memory: &MemoryRuntime,
) -> Box<bm_core::memory::authorization::SubjectLearningScope> {
    Box::new(
        bm_core::memory::authorization::SubjectLearningScope::resolve(
            memory.subject_registry(),
            memory.scoped_runtime(),
        )
        .unwrap(),
    )
}

fn grant(governor: &MemoryRuntime) -> crate::MemoryProceduralProducerControlReport {
    governor
        .control_procedural_producer(crate::MemoryProceduralProducerControlRequest {
            operation_id: "register-pfi2-witness".into(),
            expected_revision: None,
            state: ProceduralProducerStateV1::Active,
            spec: ProceduralProducerSpecV1 {
                binding_id: "witness-a".into(),
                scope: governor.procedural_producer_scope(),
                principal: ProceduralProducerPrincipalV1::LocalCapability {
                    capability_id: "executor-a".into(),
                },
                source_authority: ProceduralProducerSourceAuthorityV1::RuntimeObservation,
                claims: ProceduralProducerClaimsV1 {
                    execution_facts: true,
                    method_declarations: true,
                    usage_feedback: false,
                    method_learning_materials: false,
                    method_adoptions: false,
                    method_task_evaluations: false,
                    source_classifications: vec![
                        ProceduralSourceSensitivity::NonPrivate,
                        ProceduralSourceSensitivity::Private,
                        ProceduralSourceSensitivity::Unknown,
                    ],
                },
                tools: vec![ProceduralProducerToolV1 {
                    registry_ref: registry().registry_ref(),
                    tool_id: "extract".into(),
                    schema_fingerprint: "schema-a".into(),
                }],
                method_evaluators: Vec::new(),
                source_config_ref: "host-executor-a".into(),
            },
        })
        .unwrap()
}

fn request(memory: &MemoryRuntime, id: &str) -> MemoryTurnFinalizeRequest {
    MemoryTurnFinalizeRequest {
        turn: CanonicalTurnDelta {
            turn_id: id.into(),
            conversation: ConversationScope {
                channel: memory.scope().channel.clone(),
                chat_id: memory.scope().chat_id.clone(),
                conversation_id: Some(memory.scope().chat_id.clone()),
            },
            subject: memory.subject_id().into(),
            delivery_status: MemoryTurnDeliveryStatus::Delivered,
            source: MemoryTurnSource {
                ingress: IngressKind::User,
                channel: memory.scope().channel.clone(),
                provider: None,
                protocol: MemoryTurnProtocol::Native,
                endpoint: None,
                model_alias: None,
                model_resolved: None,
                request_id: None,
                client_conversation_hint: None,
            },
            actor: None,
            input_messages: vec![TranscriptInputMessage::user("synthetic extraction")],
            assistant_messages: vec![bm_core::memory::TranscriptAssistantMessage::complete(
                TranscriptInputMessage::assistant("failed safely"),
            )],
            tool_observations: vec![ToolObservationDigest {
                observation_id: format!("obs-{id}"),
                call_id: format!("call-{id}"),
                tool_name: "extract".into(),
                summary: "synthetic result".into(),
                external_content: false,
            }],
            external_content_used: false,
            candidate_ids: vec![],
        },
        learning: PostTurnLearningInputV3 {
            tool_call_count: 1,
            agent_tool_feedback: vec![AgentToolUsageFeedbackV3 {
                registry_ref: registry().registry_ref(),
                tool_id: "extract".into(),
                schema_fingerprint: "schema-a".into(),
                execution_facts: vec![ToolExecutionFactV1 {
                    observation_id: format!("obs-{id}"),
                    call_id: format!("call-{id}"),
                    outcome: ToolExecutionOutcome::Failed,
                    source_sensitivity: ProceduralSourceSensitivity::Private,
                    started_at: Some(1_800_000_000),
                    completed_at: Some(1_800_000_000),
                }],
                method_evidence: vec![ToolMethodEvidenceV1 {
                    method_id: format!("method-{id}"),
                    task_signature: "extract-task".into(),
                    body:
                        "1. Synthetic private intake marker.\n2. Must never enter durable evidence."
                            .into(),
                    execution_refs: vec![format!("obs-{id}")],
                    source_sensitivity: ProceduralSourceSensitivity::Private,
                    external_content: false,
                }],
            }],
            ..PostTurnLearningInputV3::empty()
        },
        pressure: PressureLevel::Normal,
        mode_input: RuntimeLifecycleModeInput::default(),
    }
}

fn image(
    platform: &StorePlatform,
) -> (
    Vec<(String, String, serde_json::Value)>,
    Vec<crate::storage::types::MemoryStoreEvent>,
) {
    (
        crate::storage::schema::JSON_NAMESPACES
            .iter()
            .flat_map(|spec| {
                platform
                    .read_json_namespace(spec.namespace)
                    .unwrap()
                    .into_iter()
                    .map(move |(key, value)| (spec.namespace.to_string(), key, value))
            })
            .collect(),
        platform.read_events().unwrap(),
    )
}

fn pl3_material_capability(
    governor: &MemoryRuntime,
) -> crate::MemoryProceduralSubmissionCapability {
    let registered = grant(governor);
    let mut spec = registered.binding.spec.clone();
    spec.claims.execution_facts = false;
    spec.claims.method_declarations = false;
    spec.claims.method_learning_materials = true;
    let revised = governor
        .control_procedural_producer(crate::MemoryProceduralProducerControlRequest {
            operation_id: "grant-pl3-materials".into(),
            expected_revision: Some(registered.binding.revision_ref().unwrap()),
            state: ProceduralProducerStateV1::Active,
            spec,
        })
        .unwrap();
    governor
        .procedural_submission_capability(&revised.binding.revision_ref().unwrap())
        .unwrap()
}

fn pl3_material_request(memory: &MemoryRuntime, id: &str) -> MemoryTurnFinalizeRequest {
    let mut request = request(memory, id);
    request.learning.agent_tool_feedback.clear();
    request.turn.tool_observations[0].summary = "Executor compared the received checksum with the authenticated expected checksum before accepting the file.".into();
    request.learning.method_learning_inputs = vec![MethodLearningInputV1 {
        registry_ref: registry().registry_ref(),
        tool_id: "extract".into(),
        schema_fingerprint: "schema-a".into(),
        materials: vec![MethodLearningMaterialV1 {
            material_id: "bounded-observation".into(),
            purpose: MethodLearningMaterialPurposeV1::VerificationObservation,
            source: MethodLearningMaterialSourceV1::ToolObservation {
                observation_id: format!("obs-{id}"),
            },
            text: request.turn.tool_observations[0].summary.clone(),
            sensitivity: ProceduralSourceSensitivity::NonPrivate,
            external_content: false,
        }],
    }];
    request
}

#[test]
fn assistant_method_material_resolves_exact_message_and_rejects_interrupted_prefix() {
    let platform = platform();
    let memory = runtime(&platform, &default_agent_subject_id("pfi2-agent"));
    let mut input = pl3_material_request(&memory, "pl3-multiple-assistant-sources");
    input.turn.assistant_messages = vec![
        TranscriptAssistantMessage::complete(TranscriptInputMessage::assistant(
            "First assistant message has no verification method.",
        )),
        TranscriptAssistantMessage::complete(TranscriptInputMessage::assistant(
            "Compare the received checksum against the authenticated expected checksum.",
        )),
    ];
    let material = &mut input.learning.method_learning_inputs[0].materials[0];
    material.source =
        MethodLearningMaterialSourceV1::CanonicalAssistantMessage { assistant_index: 1 };
    material.text = input.turn.assistant_messages[1].message.content.clone();
    assert!(memory
        .resolve_production_learning_input_sources(&input)
        .is_ok());

    let mut wrong_index = input.clone();
    wrong_index.learning.method_learning_inputs[0].materials[0].source =
        MethodLearningMaterialSourceV1::CanonicalAssistantMessage { assistant_index: 0 };
    assert!(memory
        .resolve_production_learning_input_sources(&wrong_index)
        .is_err());

    let mut interrupted = input;
    interrupted.turn.delivery_status = MemoryTurnDeliveryStatus::Cancelled;
    interrupted.turn.assistant_messages[1] =
        TranscriptAssistantMessage::interrupted_delivered_prefix(
            TranscriptInputMessage::assistant(
                "Compare the received checksum against the authenticated expected checksum.",
            ),
        );
    assert!(memory
        .resolve_production_learning_input_sources(&interrupted)
        .is_err());
}

#[test]
fn pl3_public_intake_material_requires_own_claim_and_exact_source_fragment() {
    let platform = platform();
    let governor = runtime(&platform, &system_governor_subject_id("pfi2-owner"));
    let memory = runtime(&platform, &default_agent_subject_id("pfi2-agent"));
    let capability = pl3_material_capability(&governor);
    let input = pl3_material_request(&memory, "pl3-material");
    let before = image(&platform);
    assert!(memory.finalize_turn(input.clone()).is_err());
    assert_eq!(image(&platform), before);
    let mut forged = input.clone();
    forged.learning.method_learning_inputs[0].materials[0].text =
        "An invented method that never appeared in the observation.".into();
    assert!(memory
        .finalize_turn_with_procedural_evidence(&capability, forged)
        .is_err());
    assert_eq!(image(&platform), before);
    let report = memory
        .finalize_turn_with_procedural_evidence(&capability, input.clone())
        .unwrap();
    assert!(report.transcript_commit.unwrap().committed);
    let record = platform
        .get_turn(
            &ConversationKey::new(memory.memory_space_id(), "sdk.direct", "pfi2-chat").unwrap(),
            memory.subject_id(),
            "pl3-material",
        )
        .unwrap()
        .unwrap();
    let evidence = record.learning_evidence.unwrap();
    assert_eq!(
        evidence.method_learning_inputs[0].materials,
        input.learning.method_learning_inputs[0].materials
    );
    assert!(evidence.has_authorized_content());
    assert!(!evidence.has_procedural_work());
    assert!(evidence.submitted_input_commitment.is_some());
    let missing_job = pl3_material_request(&memory, "pl3-gap-revoked");
    let context = memory.procedural_submission_context(&capability).unwrap();
    let missing_evidence = memory
        .build_post_turn_learning_evidence(&missing_job, Some(&context))
        .unwrap();
    let proof = crate::runtime::procedural_store::selection::ProceduralIntakeProof {
        store_authority_digest: platform.learning_store_authority_digest(),
        current_head: context.head,
        evidence: missing_evidence.clone(),
        store_incarnation: platform
            .procedural_store()
            .procedural_store_incarnation(memory.memory_space_id())
            .unwrap(),
        source_preconditions: context.source_preconditions,
    };
    plan_canonical_turn_delta_with_transcript(
        &platform,
        memory.memory_space_id(),
        &missing_job.turn,
        CanonicalTurnTranscriptCommitOptions {
            host_refs: vec![],
            learning_evidence: Some(missing_evidence),
            conversation_alias: None,
            perception_retention: None,
            perception_source_uses: Vec::new(),
            external_content_manifest: None,
            source_scope: Some(intake_scope(&memory)),
            mounted_relationship_id: None,
            now_secs: 1_800_000_000,
        },
    )
    .unwrap()
    .commit_with(|intent| {
        platform.append_authorized_canonical_turn_with_proof_and_perception(
            intent,
            Some(&proof),
            Vec::new(),
            None,
        )
    })
    .unwrap();
    governor
        .control_procedural_producer(crate::MemoryProceduralProducerControlRequest {
            operation_id: "revoke-pl3-materials".into(),
            expected_revision: Some(capability.binding.revision_ref().unwrap()),
            state: ProceduralProducerStateV1::Revoked,
            spec: capability.binding.spec.clone(),
        })
        .unwrap();
    let before_replay = image(&platform);
    assert!(memory
        .finalize_turn_with_procedural_evidence(&capability, missing_job)
        .is_err());
    assert_eq!(image(&platform), before_replay);
    let replay = memory
        .finalize_turn_with_procedural_evidence(&capability, input)
        .unwrap();
    assert!(!replay.transcript_commit.unwrap().committed);
    assert_eq!(
        replay.procedural_learning.state,
        MemoryConsolidationState::NotScheduled
    );
    assert_eq!(image(&platform), before_replay);
}

#[test]
fn pl3_rejected_private_material_is_body_free_and_changed_retry_conflicts() {
    let platform = platform();
    let governor = runtime(&platform, &system_governor_subject_id("pfi2-owner"));
    let memory = runtime(&platform, &default_agent_subject_id("pfi2-agent"));
    let capability = pl3_material_capability(&governor);
    let mut input = pl3_material_request(&memory, "pl3-private");
    input.learning.method_learning_inputs[0].materials[0].sensitivity =
        ProceduralSourceSensitivity::Private;
    input.learning.method_learning_inputs[0].materials[0].text =
        "Private-learning-only-marker-first".into();
    memory
        .finalize_turn_with_procedural_evidence(&capability, input.clone())
        .unwrap();
    let before = image(&platform);
    assert!(!serde_json::to_string(&before.0)
        .unwrap()
        .contains("Private-learning-only-marker-first"));
    memory
        .finalize_turn_with_procedural_evidence(&capability, input.clone())
        .unwrap();
    assert_eq!(image(&platform), before);
    input.learning.method_learning_inputs[0].materials[0].text =
        "Private-learning-only-marker-changed".into();
    assert!(memory
        .finalize_turn_with_procedural_evidence(&capability, input)
        .is_err());
    assert_eq!(image(&platform), before);
}

#[test]
fn pfi2_missing_subject_root_cannot_be_recreated_by_a_new_scope() {
    struct SyntheticDirectory(std::path::PathBuf);
    impl Drop for SyntheticDirectory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let directory = SyntheticDirectory(std::env::temp_dir().join(
        format!("bm-pfi2-missing-root-{}-{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()),
    ));
    std::fs::create_dir_all(&directory.0).unwrap();
    let database = directory.0.join("synthetic.db");
    let platform = StorePlatform::open(
        crate::StoreBackendConfig::sqlite(&database, platform().config().profile).unwrap(),
    )
    .unwrap();
    let governor = runtime(&platform, &system_governor_subject_id("pfi2-owner"));
    let registered = grant(&governor);
    let other = runtime_in_chat(
        &platform,
        &system_governor_subject_id("pfi2-owner"),
        None,
        "pfi2-other-chat",
    );
    let key = ProceduralSubjectScopeV1 {
        memory_space_id: governor.memory_space_id().into(),
        mounted_subject_id: governor.subject_id().into(),
    }
    .root_key()
    .unwrap();
    let connection = rusqlite::Connection::open(&database).unwrap();
    assert_eq!(
        connection
            .execute(
                "DELETE FROM bm_kv WHERE namespace = ?1 AND key = ?2",
                rusqlite::params!["procedural_subject_validity_roots", key]
            )
            .unwrap(),
        1
    );
    drop(connection);
    let before = image(&platform);
    let mut spec = registered.binding.spec.clone();
    spec.scope = other.procedural_producer_scope();
    spec.binding_id = "new-scope-producer".into();
    let error = other
        .control_procedural_producer(crate::MemoryProceduralProducerControlRequest {
            operation_id: "register-new-scope-after-corruption".into(),
            expected_revision: None,
            state: ProceduralProducerStateV1::Active,
            spec,
        })
        .expect_err("an absent mutable root is not proof that the subject has never registered");
    let require_repair = |error: Error| {
        let Error::Other { source, .. } = error else {
            panic!("corruption must return a typed repair failure");
        };
        let typed = source
            .downcast_ref::<crate::ProceduralLearningSdkError>()
            .unwrap();
        assert_eq!(
            typed.disposition,
            crate::ProceduralLearningSdkErrorDisposition::RepairRequired
        );
    };
    require_repair(error);
    assert_eq!(
        image(&platform),
        before,
        "corruption cannot be repaired by dropping old scope ownership"
    );
    let error = governor
        .control_procedural_producer(crate::MemoryProceduralProducerControlRequest {
            operation_id: "register-pfi2-witness".into(),
            expected_revision: None,
            state: ProceduralProducerStateV1::Active,
            spec: registered.binding.spec,
        })
        .expect_err("replaying the original operation must not bypass current closure health");
    require_repair(error);
    assert_eq!(image(&platform), before);
}

#[test]
fn pfi2_producer_registration_persists_subject_root_without_assets() {
    struct SyntheticDirectory(std::path::PathBuf);
    impl Drop for SyntheticDirectory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let directory = SyntheticDirectory(std::env::temp_dir().join(
        format!("bm-pfi2-root-{}-{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()),
    ));
    let profile = platform().config().profile;
    for backend in ["memory", "sqlite"] {
        let config = match backend {
            "memory" => crate::StoreBackendConfig::in_memory(profile).unwrap(),
            "sqlite" => {
                crate::StoreBackendConfig::sqlite(directory.0.join("sqlite.db"), profile).unwrap()
            }
            _ => unreachable!(),
        };
        let platform = StorePlatform::open(config.clone()).unwrap();
        let governor = runtime(&platform, &system_governor_subject_id("pfi2-owner"));
        let registered = grant(&governor);
        let scope = ProceduralSubjectScopeV1 {
            memory_space_id: governor.memory_space_id().into(),
            mounted_subject_id: governor.subject_id().into(),
        };
        let key = scope.root_key().unwrap();
        let read = |platform: &StorePlatform| {
            let documents = platform
                .read_json_docs_by_keys(
                    "procedural_subject_validity_roots",
                    std::slice::from_ref(&key),
                )
                .unwrap();
            let (_, doc_value) = documents
                .first()
                .expect("producer registration must atomically bind a subject root");
            let root: ProceduralSubjectValidityRootV1 =
                serde_json::from_value(doc_value.clone()).unwrap();
            root.validate(MAX_PROCEDURAL_SUBJECT_SCOPES).unwrap();
            assert!(root
                .producer_scopes
                .contains(&registered.binding.spec.scope));
            root
        };
        let initial = read(&platform);
        let genesis_before = platform
            .read_json_namespace("procedural_subject_initializations")
            .unwrap();
        assert!(!genesis_before.is_empty());
        let mut usage = registered.binding.spec.clone();
        usage.binding_id = "usage-only".into();
        usage.claims = ProceduralProducerClaimsV1 {
            execution_facts: false,
            method_declarations: false,
            usage_feedback: true,
            method_learning_materials: false,
            method_adoptions: false,
            method_task_evaluations: false,
            source_classifications: vec![],
        };
        usage.tools.clear();
        let request = crate::MemoryProceduralProducerControlRequest {
            operation_id: "register-usage-only".into(),
            expected_revision: None,
            state: ProceduralProducerStateV1::Active,
            spec: usage,
        };
        governor
            .control_procedural_producer(request.clone())
            .unwrap();
        assert_eq!(
            read(&platform),
            initial,
            "another producer in the same scope must reuse its subject root"
        );
        assert!(platform
            .read_json_namespace(AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE)
            .unwrap()
            .is_empty());
        assert!(platform
            .read_json_namespace(crate::storage::schema::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE)
            .unwrap()
            .is_empty());
        let before_retry = image(&platform);
        governor.control_procedural_producer(request).unwrap();
        assert_eq!(
            image(&platform),
            before_retry,
            "operation retry emits no duplicate root or event"
        );
        let other = runtime_in_chat(
            &platform,
            &system_governor_subject_id("pfi2-owner"),
            None,
            "second-chat",
        );
        let mut spec = registered.binding.spec.clone();
        spec.scope = other.procedural_producer_scope();
        spec.binding_id = "second-chat-producer".into();
        other
            .control_procedural_producer(crate::MemoryProceduralProducerControlRequest {
                operation_id: "register-second-chat".into(),
                expected_revision: None,
                state: ProceduralProducerStateV1::Active,
                spec,
            })
            .unwrap();
        let expected = read(&platform);
        assert!(expected
            .producer_scopes
            .contains(&other.procedural_producer_scope()));
        assert_eq!(expected.validity_epoch, initial.validity_epoch);
        assert_eq!(
            platform
                .read_json_namespace("procedural_subject_initializations")
                .unwrap(),
            genesis_before
        );
        drop(other);
        drop(governor);
        drop(platform);
        if backend != "memory" {
            let reopened = StorePlatform::open(config.clone()).unwrap();
            assert_eq!(read(&reopened), expected);
            assert_eq!(
                reopened
                    .read_json_namespace("procedural_subject_initializations")
                    .unwrap(),
                genesis_before
            );
            drop(reopened);
        }
        if backend == "file" {
            let namespace = "procedural_subject_validity_roots";
            let mut wrong_scope = registered.binding.spec.scope.clone();
            wrong_scope.chat_id = "unregistered-chat".into();
            let orphan = ProceduralSubjectValidityRootV1::initialize(
                scope,
                wrong_scope,
                MAX_PROCEDURAL_SUBJECT_SCOPES,
            )
            .unwrap();
            let before_value = serde_json::to_value(&expected).unwrap();
            let mut physical_path = None;
            for shard in
                std::fs::read_dir(directory.0.join("file/kv").join(namespace).join("_v2")).unwrap()
            {
                for entry in std::fs::read_dir(shard.unwrap().path()).unwrap() {
                    let path = entry.unwrap().path();
                    let value: serde_json::Value =
                        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
                    if value == before_value {
                        assert!(physical_path.replace(path).is_none());
                    }
                }
            }
            let physical_path = physical_path.unwrap();
            let orphan_bytes = serde_json::to_vec(&orphan).unwrap();
            std::fs::write(&physical_path, &orphan_bytes).unwrap();
            assert!(
                StorePlatform::open(config).is_err(),
                "a canonical but orphaned root must fail Store-open closure"
            );
            assert_eq!(
                std::fs::read(physical_path).unwrap(),
                orphan_bytes,
                "reopen must not repair or overwrite synthetic corruption"
            );
        }
    }
}

#[test]
fn pfi2_public_store_append_cannot_copy_a_durable_producer_grant() {
    let platform = platform();
    let governor = runtime(&platform, &system_governor_subject_id("pfi2-owner"));
    let memory = runtime(&platform, &default_agent_subject_id("pfi2-agent"));
    let registered = grant(&governor);
    let reference = registered.binding.revision_ref().unwrap();
    assert!(memory.procedural_submission_capability(&reference).is_err());
    let capability = governor
        .procedural_submission_capability(&reference)
        .unwrap();
    let before = image(&platform);
    assert!(memory
        .finalize_turn(request(&memory, "no-capability"))
        .is_err());
    assert_eq!(image(&platform), before);
    let report = memory
        .finalize_turn_with_procedural_evidence(&capability, request(&memory, "authorized"))
        .unwrap();
    assert!(report.transcript_commit.unwrap().committed);
    let source = platform
        .get_turn(
            &ConversationKey::new(memory.memory_space_id(), "sdk.direct", "pfi2-chat").unwrap(),
            memory.subject_id(),
            "authorized",
        )
        .unwrap()
        .unwrap();
    let admitted = &source
        .learning_evidence
        .as_ref()
        .unwrap()
        .agent_tool_feedback[0];
    assert_eq!(admitted.execution_facts.len(), 1);
    assert!(admitted.method_evidence.is_empty());
    assert!(!serde_json::to_string(&image(&platform).0)
        .unwrap()
        .contains("Synthetic private intake marker"));
    let forged_request = request(&memory, "copied-grant");
    let context = memory.procedural_submission_context(&capability).unwrap();
    let evidence = memory
        .build_post_turn_learning_evidence(&forged_request, Some(&context))
        .unwrap();
    let before = image(&platform);
    let plan = plan_canonical_turn_delta_with_transcript(
        &platform,
        memory.memory_space_id(),
        &forged_request.turn,
        CanonicalTurnTranscriptCommitOptions {
            host_refs: vec![],
            learning_evidence: Some(evidence),
            conversation_alias: None,
            perception_retention: None,
            perception_source_uses: Vec::new(),
            external_content_manifest: None,
            source_scope: Some(intake_scope(&memory)),
            mounted_relationship_id: None,
            now_secs: 1_800_000_000,
        },
    )
    .unwrap();
    assert!(
        plan.commit_with(|intent| platform.append_canonical_turn_intent(intent))
            .is_err(),
        "copying a persisted producer grant must not grant public Store append authority"
    );
    assert_eq!(image(&platform), before);
}

#[test]
fn pfi2_intake_proof_is_exact_and_fenced_across_retry_and_revocation() {
    let platform = platform();
    let governor = runtime(&platform, &system_governor_subject_id("pfi2-owner"));
    let memory = runtime(&platform, &default_agent_subject_id("pfi2-agent"));
    let mut ordinary = request(&memory, "ordinary-empty");
    ordinary.learning = PostTurnLearningInputV3::empty();
    ordinary.learning.tool_call_count = ordinary.turn.tool_observations.len() as u32;
    assert!(
        memory
            .finalize_turn(ordinary)
            .unwrap()
            .transcript_commit
            .unwrap()
            .committed
    );
    let registered = grant(&governor);
    let capability = governor
        .procedural_submission_capability(&registered.binding.revision_ref().unwrap())
        .unwrap();
    let make_plan = |id: &str| {
        let request = request(&memory, id);
        let context = memory.procedural_submission_context(&capability).unwrap();
        let evidence = memory
            .build_post_turn_learning_evidence(&request, Some(&context))
            .unwrap();
        let proof = crate::runtime::procedural_store::selection::ProceduralIntakeProof {
            store_authority_digest: platform.learning_store_authority_digest(),
            current_head: context.head,
            evidence: evidence.clone(),
            store_incarnation: platform
                .procedural_store()
                .procedural_store_incarnation(memory.memory_space_id())
                .unwrap(),
            source_preconditions: context.source_preconditions,
        };
        let plan = plan_canonical_turn_delta_with_transcript(
            &platform,
            memory.memory_space_id(),
            &request.turn,
            CanonicalTurnTranscriptCommitOptions {
                host_refs: vec![],
                learning_evidence: Some(evidence),
                conversation_alias: None,
                perception_retention: None,
                perception_source_uses: Vec::new(),
                external_content_manifest: None,
                source_scope: Some(intake_scope(&memory)),
                mounted_relationship_id: None,
                now_secs: 1_800_000_000,
            },
        )
        .unwrap();
        (plan, proof)
    };
    let (_, proof_a) = make_plan("proof-a");
    let (plan_b, _) = make_plan("proof-b");
    let before = image(&platform);
    assert!(plan_b
        .commit_with(|intent| {
            platform.append_authorized_canonical_turn_with_proof_and_perception(
                intent,
                Some(&proof_a),
                Vec::new(),
                None,
            )
        })
        .is_err());
    assert_eq!(image(&platform), before);
    let foreign_platform = self::platform();
    let foreign = runtime(&foreign_platform, &default_agent_subject_id("pfi2-agent"));
    let foreign_before = image(&foreign_platform);
    assert!(foreign
        .finalize_turn_with_procedural_evidence(&capability, request(&foreign, "foreign"))
        .is_err());
    assert_eq!(image(&foreign_platform), foreign_before);
    let first = memory
        .finalize_turn_with_procedural_evidence(&capability, request(&memory, "retry"))
        .unwrap();
    let committed = image(&platform);
    let retry = memory
        .finalize_turn_with_procedural_evidence(&capability, request(&memory, "retry"))
        .unwrap();
    assert!(!retry.transcript_commit.unwrap().committed);
    assert_eq!(
        image(&platform),
        committed,
        "transport retry cannot append another turn/job/event"
    );
    let (gap_plan, gap_proof) = make_plan("gap-active");
    gap_plan
        .commit_with(|intent| {
            platform.append_authorized_canonical_turn_with_proof_and_perception(
                intent,
                Some(&gap_proof),
                Vec::new(),
                None,
            )
        })
        .unwrap();
    let recovered = memory
        .finalize_turn_with_procedural_evidence(&capability, request(&memory, "gap-active"))
        .unwrap();
    assert!(!recovered.transcript_commit.unwrap().committed);
    assert_eq!(
        recovered.memory_consolidation.reason,
        "governance_intent_created"
    );
    assert_eq!(
        recovered.procedural_learning.reason,
        "procedural_intent_created"
    );
    let recovered_image = image(&platform);
    let recovered_retry = memory
        .finalize_turn_with_procedural_evidence(&capability, request(&memory, "gap-active"))
        .unwrap();
    assert_eq!(
        recovered_retry.procedural_learning.reason,
        "procedural_intent_already_present"
    );
    assert_eq!(image(&platform), recovered_image);
    for (id, transition) in [
        ("replay-masked", TranscriptLifecycleTransition::Mask),
        ("replay-deleted", TranscriptLifecycleTransition::DeleteRaw),
    ] {
        let input = request(&memory, id);
        memory
            .finalize_turn_with_procedural_evidence(&capability, input.clone())
            .unwrap();
        memory
            .request_transcript_lifecycle(MemoryTranscriptLifecycleRequest {
                memory_space_id: memory.memory_space_id().into(),
                channel_id: "sdk.direct".into(),
                conversation_id: "pfi2-chat".into(),
                turn_id: Some(id.into()),
                transition,
                reason: "replay source withdrawn".into(),
            })
            .unwrap();
        let withdrawn = image(&platform);
        let error = memory
            .finalize_turn_with_procedural_evidence(&capability, input)
            .err()
            .expect("withdrawn raw input must reject replay");
        let Error::Other { source, .. } = error else {
            panic!("withdrawn raw input must return a typed procedural error");
        };
        let typed = source
            .downcast_ref::<crate::ProceduralLearningSdkError>()
            .unwrap();
        assert_eq!(
            typed.key,
            crate::ProceduralLearningErrorKeyV1::EvidenceConflict
        );
        assert_eq!(image(&platform), withdrawn);
    }
    let (revoked_gap_plan, revoked_gap_proof) = make_plan("gap-revoked");
    revoked_gap_plan
        .commit_with(|intent| {
            platform.append_authorized_canonical_turn_with_proof_and_perception(
                intent,
                Some(&revoked_gap_proof),
                Vec::new(),
                None,
            )
        })
        .unwrap();
    let (stale_plan, stale_proof) = make_plan("revoke-race");
    governor
        .control_procedural_producer(crate::MemoryProceduralProducerControlRequest {
            operation_id: "revoke-witness".into(),
            spec: registered.binding.spec.clone(),
            state: ProceduralProducerStateV1::Revoked,
            expected_revision: Some(registered.binding.revision_ref().unwrap()),
        })
        .unwrap();
    let revoked = image(&platform);
    assert!(memory
        .finalize_turn_with_procedural_evidence(&capability, request(&memory, "gap-revoked"))
        .is_err());
    assert_eq!(image(&platform), revoked);
    assert!(stale_plan
        .commit_with(|intent| {
            platform.append_authorized_canonical_turn_with_proof_and_perception(
                intent,
                Some(&stale_proof),
                Vec::new(),
                None,
            )
        })
        .is_err());
    assert!(memory
        .finalize_turn_with_procedural_evidence(&capability, request(&memory, "after-revoke"))
        .is_err());
    let historical = memory
        .finalize_turn_with_procedural_evidence(&capability, request(&memory, "retry"))
        .unwrap();
    assert!(!historical.transcript_commit.unwrap().committed);
    assert_eq!(
        historical.memory_consolidation.job_id,
        first.memory_consolidation.job_id
    );
    assert_eq!(
        historical.procedural_learning.job_id,
        first.procedural_learning.job_id
    );
    let mut changed_input = request(&memory, "retry");
    changed_input.learning.agent_tool_feedback[0].execution_facts[0].outcome =
        ToolExecutionOutcome::Succeeded;
    assert!(memory
        .finalize_turn_with_procedural_evidence(&capability, changed_input)
        .is_err());
    assert_eq!(
        image(&platform),
        revoked,
        "revocation must fence new intake while historical replay stays read-only"
    );
}

#[test]
fn pfi2_governed_source_requires_a_real_current_source_before_producer_creation() {
    let platform = platform();
    let governor = runtime(&platform, &system_governor_subject_id("pfi2-owner"));
    let mut spec = grant(&governor).binding.spec;
    spec.binding_id = "governed-source".into();
    spec.claims.execution_facts = false;
    spec.source_authority = ProceduralProducerSourceAuthorityV1::GovernedSource {
        source_revision: GovernedOwnerRevisionRef::try_new(
            GovernedMemoryOwnerRef::new(
                GovernedMemoryOwnerPlane::EvidenceDocument,
                "missing-source",
            ),
            1,
        )
        .unwrap(),
    };
    let before = image(&platform);
    assert!(
        governor
            .control_procedural_producer(crate::MemoryProceduralProducerControlRequest {
                operation_id: "register-missing-source".into(),
                spec,
                state: ProceduralProducerStateV1::Active,
                expected_revision: None,
            })
            .is_err(),
        "a canonical reference is not evidence that the governed source exists"
    );
    assert_eq!(image(&platform), before);
}

#[test]
fn pfi2_governed_source_revision_fences_intake_and_claimed_application() {
    let platform = platform();
    let governor = runtime(&platform, &system_governor_subject_id("pfi2-owner"));
    let memory = runtime(&platform, &default_agent_subject_id("pfi2-agent"));
    let write_source = |revision: u64, authority: MemoryEvidenceAuthority, external: bool| {
        let body = format!(
            "1. Check the synthetic input.\n2. Validate the extracted fields. Revision {revision}."
        );
        let locator = if external {
            "synthetic://pfi2/external-source"
        } else {
            "synthetic://pfi2/source"
        };
        let group = canonical_recall_evidence_group(locator);
        let draft = GovernedEvidenceDocumentDraft {
            memory_space_id: memory.memory_space_id().into(),
            mounted_subject_id: memory.subject_id().into(),
            document_id: if external {
                "pfi2-external-source".into()
            } else {
                "pfi2-method-source".into()
            },
            scope: Default::default(),
            collection_id: None,
            logical_document_id: None,
            part_index: None,
            part_count: None,
            valid_from: None,
            valid_until: None,
            source_kind: if !external {
                GovernedEvidenceDocumentSourceKind::StructuredMaterial
            } else {
                GovernedEvidenceDocumentSourceKind::ExternalContent
            },
            source_locator: locator.into(),
            canonical_evidence_group: group.clone(),
            evidence_family_group: None,
            source_revision: revision,
            content_digest: governed_evidence_document_content_digest(
                locator,
                &group,
                None,
                &body,
                &[],
            ),
            body,
            chunks: vec![],
            authority,
            privacy: MemoryPrivacyClass::SharedWithSubject,
            observed_at: 1_799_999_900 + revision,
        };
        memory
            .write(MemoryWriteRequest::GovernedEvidenceDocuments {
                mutations: vec![MemoryEvidenceDocumentMutation::Upsert {
                    draft: Box::new(draft),
                }],
            })
            .unwrap();
    };
    write_source(1, MemoryEvidenceAuthority::WorldObservation, false);
    let mut spec = grant(&governor).binding.spec;
    spec.binding_id = "real-governed-source".into();
    spec.claims.execution_facts = false;
    spec.source_authority = ProceduralProducerSourceAuthorityV1::GovernedSource {
        source_revision: GovernedOwnerRevisionRef::try_new(
            GovernedMemoryOwnerRef::new(
                GovernedMemoryOwnerPlane::EvidenceDocument,
                "pfi2-method-source",
            ),
            1,
        )
        .unwrap(),
    };
    let registered = governor
        .control_procedural_producer(crate::MemoryProceduralProducerControlRequest {
            operation_id: "register-real-source".into(),
            spec,
            state: ProceduralProducerStateV1::Active,
            expected_revision: None,
        })
        .unwrap();
    let capability = governor
        .procedural_submission_capability(&registered.binding.revision_ref().unwrap())
        .unwrap();
    let candidate = |id: &str| {
        let mut value = request(&memory, id);
        let group = &mut value.learning.agent_tool_feedback[0];
        group.execution_facts.clear();
        let method = &mut group.method_evidence[0];
        method.body = "1. Check the synthetic input.\n2. Validate the extracted fields.".into();
        method.source_sensitivity = ProceduralSourceSensitivity::NonPrivate;
        method.execution_refs.clear();
        value
    };
    let positive = memory
        .finalize_turn_with_procedural_evidence(&capability, candidate("source-positive"))
        .unwrap();
    let first = memory
        .claim_due_procedural_feedback_job(
            &positive.procedural_learning.job_id.unwrap(),
            "source-worker",
            1_800_000_060,
        )
        .unwrap();
    memory
        .run_claimed_procedural_feedback_job(&first, "source-worker")
        .unwrap();
    let materials = platform
        .read_json_namespace(AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE)
        .unwrap();
    assert!(
        materials
            .iter()
            .any(
                |(_, doc_value)| serde_json::from_value::<AgentToolExperienceRevisionMaterialV4>(
                    doc_value.clone()
                )
                .is_ok_and(|material| material.status
                    == bm_core::skills::AgentToolExperienceStatus::Candidate
                    && matches!(
                        material.body,
                        bm_core::skills::AgentToolExperienceBodyV1::Method { .. }
                    ))
            ),
        "a real governed method source must produce a candidate without inventing execution proof"
    );
    let submitted = memory
        .finalize_turn_with_procedural_evidence(&capability, candidate("source-before-change"))
        .unwrap();
    let claimed = memory
        .claim_due_procedural_feedback_job(
            &submitted.procedural_learning.job_id.unwrap(),
            "source-worker",
            1_800_000_060,
        )
        .unwrap();
    let pending = candidate("source-race");
    let context = memory.procedural_submission_context(&capability).unwrap();
    let evidence = memory
        .build_post_turn_learning_evidence(&pending, Some(&context))
        .unwrap();
    let proof = crate::runtime::procedural_store::selection::ProceduralIntakeProof {
        store_authority_digest: platform.learning_store_authority_digest(),
        store_incarnation: capability.store_incarnation.clone(),
        current_head: context.head,
        evidence: evidence.clone(),
        source_preconditions: context.source_preconditions,
    };
    let plan = plan_canonical_turn_delta_with_transcript(
        &platform,
        memory.memory_space_id(),
        &pending.turn,
        CanonicalTurnTranscriptCommitOptions {
            host_refs: vec![],
            learning_evidence: Some(evidence),
            conversation_alias: None,
            perception_retention: None,
            perception_source_uses: Vec::new(),
            external_content_manifest: None,
            source_scope: Some(intake_scope(&memory)),
            mounted_relationship_id: None,
            now_secs: 1_800_000_000,
        },
    )
    .unwrap();
    let subject_key = bm_core::memory::ProceduralSubjectScopeV1 {
        memory_space_id: memory.memory_space_id().into(),
        mounted_subject_id: memory.subject_id().into(),
    }
    .root_key()
    .unwrap();
    let read_root = || {
        serde_json::from_value::<bm_core::memory::ProceduralSubjectValidityRootV1>(
            platform
                .read_json_docs_by_keys(
                    crate::runtime::recall_store::PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
                    std::slice::from_ref(&subject_key),
                )
                .unwrap()
                .pop()
                .unwrap()
                .1,
        )
        .unwrap()
    };
    let source_before = read_root();
    write_source(2, MemoryEvidenceAuthority::WorldObservation, false);
    let source_after = read_root();
    assert_eq!(source_after.validity_epoch, source_before.validity_epoch + 1,
            "source mutation must atomically fence existing learned candidates, not only reject future intake");
    assert!(!matches!(
        source_after.state,
        bm_core::memory::ProceduralSubjectValidityStateV1::Ready { .. }
    ));
    let before = image(&platform);
    assert!(memory
        .finalize_turn_with_procedural_evidence(&capability, candidate("source-after-change"))
        .is_err());
    assert!(
        plan.commit_with(|intent| {
            platform.append_authorized_canonical_turn_with_proof_and_perception(
                intent,
                Some(&proof),
                Vec::new(),
                None,
            )
        })
        .is_err(),
        "an exact source read must be CAS-fenced against withdrawal before commit"
    );
    assert!(memory
        .run_claimed_procedural_feedback_job(&claimed, "source-worker")
        .is_err());
    assert_eq!(image(&platform), before);
    write_source(1, MemoryEvidenceAuthority::WorldObservation, true);
    let before = image(&platform);
    let mut external = registered.binding.spec.clone();
    external.binding_id = "external-kind-source".into();
    if let ProceduralProducerSourceAuthorityV1::GovernedSource { source_revision } =
        &mut external.source_authority
    {
        source_revision.owner_ref.owner_id = "pfi2-external-source".into();
    }
    assert!(
        governor
            .control_procedural_producer(crate::MemoryProceduralProducerControlRequest {
                operation_id: "register-external-kind".into(),
                spec: external,
                state: ProceduralProducerStateV1::Active,
                expected_revision: None,
            })
            .is_err(),
        "an explicitly external source kind must not be laundered through a WorldObservation tag"
    );
    assert_eq!(image(&platform), before);
    governor
        .control_procedural_producer(crate::MemoryProceduralProducerControlRequest {
            operation_id: "withdraw-invalid-source".into(),
            spec: registered.binding.spec.clone(),
            state: ProceduralProducerStateV1::Revoked,
            expected_revision: Some(registered.binding.revision_ref().unwrap()),
        })
        .unwrap();
}

fn shared_source_runtime(platform: &StorePlatform, agent: &str, governor: bool) -> MemoryRuntime {
    let mut subjects = SubjectRegistry::single_agent_default("pfi2-owner", "pfi2-agent").unwrap();
    subjects
        .upsert_subject(SubjectDescriptor::agent_persona(
            default_agent_subject_id("pfi2-agent-b"),
            "Synthetic B",
        ))
        .unwrap();
    subjects
        .upsert_subject(SubjectDescriptor::agent_persona(
            default_agent_subject_id("pfi2-agent-c"),
            "Synthetic C",
        ))
        .unwrap();
    let mut scoped = SubjectScopedRuntime::single_agent_default("pfi2-owner", agent, None).unwrap();
    if governor {
        scoped.actor_subject_id = system_governor_subject_id("pfi2-owner");
    }
    MemoryRuntime::builder()
        .identity(MemoryIdentity::new(agent, "pfi2-owner").unwrap())
        .subject_registry(subjects)
        .scoped_runtime(scoped)
        .scope(MemoryScope::new("sdk.direct", format!("pfi2-chat-{agent}")).unwrap())
        .store(crate::MemoryStoreHandle::from_platform(platform.clone()))
        .clock(Arc::new(Clock))
        .capability_policy(MemoryCapabilityPolicy::strict_profile())
        .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
        .space_knowledge_write_allowed(true)
        .agent_tool_registry(registry())
        .build()
        .unwrap()
}

fn shared_sources(memory: &MemoryRuntime, revision: u64) -> MemoryWriteRequest {
    MemoryWriteRequest::GovernedEvidenceDocuments {
        mutations: ["shared-method-a", "shared-method-b"]
            .into_iter()
            .map(|id| {
                let locator = format!("synthetic://pfi2/{id}");
                let group = canonical_recall_evidence_group(&locator);
                let body = format!("Synthetic method foundation {id}, revision {revision}");
                MemoryEvidenceDocumentMutation::Upsert {
                    draft: Box::new(GovernedEvidenceDocumentDraft {
                        memory_space_id: memory.memory_space_id().into(),
                        mounted_subject_id: memory.subject_id().into(),
                        document_id: id.into(),
                        scope: bm_core::memory::EvidenceDocumentScope::SpaceShared,
                        collection_id: None,
                        logical_document_id: None,
                        part_index: None,
                        part_count: None,
                        valid_from: None,
                        valid_until: None,
                        source_kind: GovernedEvidenceDocumentSourceKind::StructuredMaterial,
                        source_locator: locator.clone(),
                        canonical_evidence_group: group.clone(),
                        evidence_family_group: None,
                        source_revision: revision,
                        content_digest: governed_evidence_document_content_digest(
                            &locator,
                            &group,
                            None,
                            &body,
                            &[],
                        ),
                        body,
                        chunks: vec![],
                        authority: MemoryEvidenceAuthority::WorldObservation,
                        privacy: MemoryPrivacyClass::PublicRuntime,
                        observed_at: 1_799_999_900 + revision,
                    }),
                }
            })
            .collect(),
    }
}

#[test]
fn pfi2_shared_sources_fence_every_dependent_once_and_reopen() {
    shared_sources_fence_every_dependent_once_and_reopen("write");
}

#[test]
fn pfi2_exact_source_read_proof_requires_real_scope_and_preimage_without_reverse_fanout() {
    use crate::runtime::procedural_store::source_dependents_verify::read_verified_source_dependents_in_snapshot;
    use crate::runtime::recall_store::evidence_manifest::GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE;
    use crate::runtime::recall_store::{
        PROCEDURAL_PRODUCER_HEAD_NAMESPACE, PROCEDURAL_SOURCE_DEPENDENTS_NAMESPACE,
    };
    use crate::storage::types::Precondition;
    let platform = platform();
    let a = shared_source_runtime(&platform, "pfi2-agent", false);
    let b = shared_source_runtime(&platform, "pfi2-agent-b", false);
    let created = a
        .write_operation("source-proof-create", shared_sources(&a, 1))
        .unwrap();
    let crate::MemoryMutationExecution::Committed { receipt, .. } = created else {
        panic!("real source creation must commit");
    };
    let governor = shared_source_runtime(&platform, "pfi2-agent", true);
    let mut spec = grant(&governor).binding.spec;
    spec.binding_id = "source-proof-dependent".into();
    spec.claims.execution_facts = false;
    let owner_ref = GovernedMemoryOwnerRef::new(
        GovernedMemoryOwnerPlane::EvidenceDocument,
        "shared-method-a",
    );
    spec.source_authority = ProceduralProducerSourceAuthorityV1::GovernedSource {
        source_revision: GovernedOwnerRevisionRef::try_new(owner_ref.clone(), 1).unwrap(),
    };
    let dependent = governor
        .control_procedural_producer(crate::MemoryProceduralProducerControlRequest {
            operation_id: "source-proof-register".into(),
            expected_revision: None,
            spec,
            state: ProceduralProducerStateV1::Active,
        })
        .unwrap();
    let (doc_key, doc_value) = platform
        .read_json_namespace(GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE)
        .unwrap()
        .into_iter()
        .find(|(_, value)| value["document_id"] == "shared-method-a")
        .unwrap();
    let condition = Precondition::JsonExact {
        namespace: GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.to_string(),
        key: doc_key,
        expected: doc_value,
    };
    let before = image(&platform);
    let (root_opt, observed) = platform
        .storage()
        .with_snapshot(|snap| {
            read_verified_source_dependents_in_snapshot(
                snap,
                b.memory_space_id(),
                &owner_ref,
                platform.capacity(),
            )
        })
        .unwrap();
    assert!(
        root_opt.is_some(),
        "the real governed source must yield a verified dependents root"
    );
    let reads = observed
        .iter()
        .filter_map(|pre| match pre {
            Precondition::JsonExact { namespace, key, .. }
            | Precondition::JsonAbsent { namespace, key } => Some((namespace.clone(), key.clone())),
            _ => None,
        })
        .collect_btree_set();
    assert!(
        reads.contains(&(
            MEMORY_MUTATION_RECEIPT_NAMESPACE.into(),
            receipt.identity.storage_key()
        )),
        "the real foreign source operation must have a read proof"
    );
    assert!(reads
        .iter()
        .any(|(ns, _)| ns == PROCEDURAL_SOURCE_DEPENDENTS_NAMESPACE));
    assert!(
        !reads.contains(&(
            PROCEDURAL_PRODUCER_HEAD_NAMESPACE.into(),
            dependent.binding.spec.binding_key().unwrap()
        )),
        "a read-only source must not discover reverse producer/job/body dependencies"
    );

    let mut wrong_address = condition.clone();
    let Precondition::JsonExact { key, .. } = &mut wrong_address else {
        unreachable!()
    };
    key.push_str("-forged");
    let mut wrong_image = condition.clone();
    let Precondition::JsonExact { expected, .. } = &mut wrong_image else {
        unreachable!()
    };
    expected["body"] = serde_json::json!("forged source image");
    for (label, forged) in [("address", wrong_address), ("preimage", wrong_image)] {
        let mut gplan = crate::runtime::scoped_adapters::governed_commit::GovernedMutationPlan::new(
            format!("source-proof-forged-{label}"),
            "write",
            b.memory_write_transaction_scope(),
        );
        gplan.preconditions.push(forged);
        assert!(
            platform.commit_governed_mutation_plan(gplan).is_err(),
            "{label} cannot mint a source read proof"
        );
    }
    let foreign_root = platform
        .storage()
        .with_snapshot(|snap| {
            read_verified_source_dependents_in_snapshot(
                snap,
                "space:another-owner",
                &owner_ref,
                platform.capacity(),
            )
        })
        .unwrap()
        .0;
    assert!(
        foreign_root.is_none(),
        "foreign memory space cannot claim another space's source root"
    );
    let mut tiny_budget = platform.capacity();
    tiny_budget.kv_max_entries = 1;
    assert!(
        platform
            .storage()
            .with_snapshot(|snap| {
                read_verified_source_dependents_in_snapshot(
                    snap,
                    b.memory_space_id(),
                    &owner_ref,
                    tiny_budget,
                )
            })
            .is_err(),
        "exact source proofs remain within the existing read budget"
    );
    assert_eq!(
        image(&platform),
        before,
        "proof validation never mutates durable state"
    );
}

#[test]
fn pfi2_archive_changed_sources_fence_every_dependent_once_and_reopen() {
    shared_sources_fence_every_dependent_once_and_reopen("archive_update");
}

#[test]
fn pfi2_archive_plain_tool_turn_replacement_preserves_other_subject_queries() {
    let directory = std::env::temp_dir().join(format!(
        "bm-pfi2-plain-archive-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let profile = platform().config().profile;
    for backend in ["memory", "sqlite"] {
        let config = match backend {
            "memory" => crate::StoreBackendConfig::in_memory(profile).unwrap(),
            "sqlite" => {
                crate::StoreBackendConfig::sqlite(directory.join("sqlite.db"), profile).unwrap()
            }
            _ => unreachable!(),
        };
        let platform = StorePlatform::open(config.clone()).unwrap();
        for agent in ["pfi2-agent", "pfi2-agent-b"] {
            let memory = shared_source_runtime(&platform, agent, false);
            let mut turn = request(&memory, "plain-tool-turn").turn;
            turn.conversation.chat_id = memory.scope().chat_id.clone();
            turn.conversation.conversation_id = Some(memory.scope().chat_id.clone());
            memory
                .commit_transcript(crate::MemoryTranscriptCommitRequest {
                    turn,
                    host_refs: Vec::new(),
                })
                .unwrap();
        }
        let records = platform
            .read_json_namespace(crate::storage::schema::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE)
            .unwrap();
        assert_eq!(records.len(), 2);
        assert!(records.iter().all(|(_, value)| {
            serde_json::from_value::<bm_core::memory::TranscriptTurnHeader>(value.clone())
                .is_ok_and(|header| {
                    header.learning_evidence.is_none()
                        && header
                            .settled_summary
                            .as_ref()
                            .is_some_and(|s| !s.tool_observations.is_empty())
                })
        }));
        assert!(platform
            .read_json_namespace(crate::runtime::recall_store::PROCEDURAL_FEEDBACK_JOB_NAMESPACE)
            .unwrap()
            .is_empty());
        let a = shared_source_runtime(&platform, "pfi2-agent", false);
        let scope =
            crate::MemoryArchiveScope::subject(a.memory_space_id(), a.subject_id()).unwrap();
        let round_trip = |policy| {
            let archive = crate::export_memory_space_from_platform_with_budget(
                &platform,
                crate::MemorySpaceExportRequest {
                    scope: scope.clone(),
                    private_material_policy: policy,
                },
                None,
            )?
            .archive;
            crate::import_memory_space_from_platform_with_budget(
                &platform,
                crate::MemorySpaceImportRequest {
                    scope: scope.clone(),
                    expected_private_material_policy: policy,
                    archive,
                },
                None,
            )
        };
        let error =
            round_trip(crate::MemorySpacePrivateMaterialPolicy::ExcludePrivate).unwrap_err();
        let bm_core::Error::Other { source, .. } = error else {
            panic!("expected a typed omission conflict")
        };
        assert_eq!(
            source.downcast_ref::<crate::MemorySpaceImportConflict>(),
            Some(&crate::MemorySpaceImportConflict::TranscriptTurnsOmitted {
                scope: scope.clone(),
                turn_count: 1
            })
        );
        assert_eq!(
            platform
                .read_json_namespace(crate::storage::schema::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE)
                .unwrap(),
            records
        );
        round_trip(crate::MemorySpacePrivateMaterialPolicy::IncludePrivate)
            .expect("plain tool observations roundtrip with their retained transcript");
        drop(a);
        let platform = if backend == "memory" {
            platform
        } else {
            drop(platform);
            StorePlatform::open(config).expect("transcript query state survives reopen")
        };
        assert_eq!(
            platform
                .read_json_namespace(crate::storage::schema::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE)
                .unwrap(),
            records
        );
        for agent in ["pfi2-agent", "pfi2-agent-b"] {
            let memory = shared_source_runtime(&platform, agent, false);
            let page = memory
                .query_transcript_timeline(crate::MemoryTranscriptTimelineRequest {
                    channel_id: memory.scope().channel.clone(),
                    conversation_id: memory.scope().chat_id.clone(),
                    anchor: TranscriptTimelineAnchor::Latest,
                    limit: 8,
                    cursor: None,
                    view: TranscriptReplayView::HostUi,
                })
                .unwrap();
            assert_eq!(
                page.page.turns.len(),
                1,
                "{agent} retains its searchable turn"
            );
        }
    }
    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
fn pfi2_archive_removed_sources_fence_every_dependent_once_and_reopen() {
    shared_sources_fence_every_dependent_once_and_reopen("archive_delete");
}

fn shared_sources_fence_every_dependent_once_and_reopen(change: &str) {
    struct SyntheticDirectory(std::path::PathBuf);
    impl Drop for SyntheticDirectory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let directory = SyntheticDirectory(std::env::temp_dir().join(
        format!("bm-pfi2-shared-source-{change}-{}-{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()),
    ));
    let profile = platform().config().profile;
    for backend in ["memory", "sqlite"] {
        let config = match backend {
            "memory" => crate::StoreBackendConfig::in_memory(profile).unwrap(),
            "sqlite" => {
                crate::StoreBackendConfig::sqlite(directory.0.join("sqlite.db"), profile).unwrap()
            }
            _ => unreachable!(),
        };
        let platform = StorePlatform::open(config.clone()).unwrap();
        let a = shared_source_runtime(&platform, "pfi2-agent", false);
        a.write(shared_sources(&a, 1))
            .unwrap_or_else(|error| panic!("{backend}/{change}: source initialization: {error:?}"));
        let mut subject_epochs = BTreeMap::new();
        for agent in ["pfi2-agent", "pfi2-agent-b"] {
            let governor = shared_source_runtime(&platform, agent, true);
            let memory = shared_source_runtime(&platform, agent, false);
            let template = grant(&governor).binding.spec;
            for id in ["shared-method-a", "shared-method-b"] {
                let mut spec = template.clone();
                spec.binding_id = id.into();
                spec.claims.execution_facts = false;
                spec.source_authority = ProceduralProducerSourceAuthorityV1::GovernedSource {
                    source_revision: GovernedOwnerRevisionRef::try_new(
                        GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::EvidenceDocument, id),
                        1,
                    )
                    .unwrap(),
                };
                let registered = governor
                    .control_procedural_producer(crate::MemoryProceduralProducerControlRequest {
                        operation_id: format!("register-{id}"),
                        expected_revision: None,
                        state: ProceduralProducerStateV1::Active,
                        spec,
                    })
                    .unwrap_or_else(|error| {
                        panic!("{backend}/{change}/{agent}/{id}: source reference: {error:?}")
                    });
                let capability = governor
                    .procedural_submission_capability(&registered.binding.revision_ref().unwrap())
                    .unwrap();
                let mut candidate = request(&memory, id);
                candidate.turn.conversation.chat_id = memory.scope().chat_id.clone();
                candidate.turn.conversation.conversation_id = Some(memory.scope().chat_id.clone());
                candidate.learning.agent_tool_feedback[0]
                    .execution_facts
                    .clear();
                candidate.learning.agent_tool_feedback[0].method_evidence[0]
                    .execution_refs
                    .clear();
                candidate.learning.agent_tool_feedback[0].method_evidence[0].source_sensitivity =
                    ProceduralSourceSensitivity::NonPrivate;
                candidate.learning.agent_tool_feedback[0].method_evidence[0].body =
                    "1. Check the synthetic input.\n2. Validate the extracted fields.".into();
                let report = memory
                    .finalize_turn_with_procedural_evidence(&capability, candidate)
                    .unwrap();
                let job = memory
                    .claim_due_procedural_feedback_job(
                        &report.procedural_learning.job_id.unwrap(),
                        "shared-source-worker",
                        1_800_000_060,
                    )
                    .unwrap();
                memory
                    .run_claimed_procedural_feedback_job(&job, "shared-source-worker")
                    .unwrap_or_else(|error| panic!("{backend}/{agent}/{id}: {error:?}"));
            }
            let key = ProceduralSubjectScopeV1 {
                memory_space_id: memory.memory_space_id().into(),
                mounted_subject_id: memory.subject_id().into(),
            }
            .root_key()
            .unwrap();
            let root: ProceduralSubjectValidityRootV1 = serde_json::from_value(
                platform
                    .read_json_docs_by_keys(
                        crate::runtime::recall_store::PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
                        std::slice::from_ref(&key),
                    )
                    .unwrap()
                    .pop()
                    .unwrap()
                    .1,
            )
            .unwrap();
            assert!(root
                .permits_learning_reads(MAX_PROCEDURAL_SUBJECT_SCOPES)
                .unwrap());
            let learned = platform
                .read_json_namespace(AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE)
                .unwrap();
            assert!(
                learned.iter().any(|(_, value)| serde_json::from_value::<
                    AgentToolExperienceRevisionMaterialV4,
                >(value.clone())
                .is_ok_and(|material| material.owning_scope
                    == bm_core::skills::AgentToolExperienceOwningScopeV1::Subject {
                        mounted_subject_id: memory.subject_id().into()
                    }
                    && matches!(
                        material.body,
                        bm_core::skills::AgentToolExperienceBodyV1::Method { .. }
                    ))),
                "every dependent must have actual learned material"
            );
            subject_epochs.insert(key, root.validity_epoch);
        }
        if change == "write" {
            a.write(shared_sources(&a, 2)).unwrap();
        } else {
            let scope =
                crate::MemoryArchiveScope::subject(a.memory_space_id(), a.subject_id()).unwrap();
            let redacted = crate::export_memory_space_from_platform_with_budget(
                &platform,
                crate::MemorySpaceExportRequest {
                    scope: scope.clone(),
                    private_material_policy:
                        crate::MemorySpacePrivateMaterialPolicy::ExcludePrivate,
                },
                None,
            )
            .unwrap()
            .archive;
            let before_rejected = image(&platform);
            let error = crate::import_memory_space_from_platform_with_budget(
                &platform,
                crate::MemorySpaceImportRequest {
                    scope: scope.clone(),
                    expected_private_material_policy:
                        crate::MemorySpacePrivateMaterialPolicy::ExcludePrivate,
                    archive: redacted,
                },
                None,
            )
            .expect_err("a public-only replacement cannot remove retained local learning sources");
            let Error::Other { source, .. } = error else {
                panic!("expected typed archive conflict: {error:?}")
            };
            assert_eq!(
                source.downcast_ref::<crate::MemorySpaceImportConflict>(),
                Some(&crate::MemorySpaceImportConflict::ProtectedTranscriptSourceMissing)
            );
            assert_eq!(
                image(&platform),
                before_rejected,
                "rejected public archive must leave every owner and event unchanged"
            );
            let export = |store: &StorePlatform| {
                crate::export_memory_space_from_platform_with_budget(
                    store,
                    crate::MemorySpaceExportRequest {
                        scope: scope.clone(),
                        private_material_policy:
                            crate::MemorySpacePrivateMaterialPolicy::IncludePrivate,
                    },
                    None,
                )
                .unwrap()
                .archive
            };
            let import = |store: &StorePlatform, archive| {
                crate::import_memory_space_from_platform_with_budget(
                    store,
                    crate::MemorySpaceImportRequest {
                        scope: scope.clone(),
                        expected_private_material_policy:
                            crate::MemorySpacePrivateMaterialPolicy::IncludePrivate,
                        archive,
                    },
                    None,
                )
            };
            let original = export(&platform);
            let original_transcripts = platform
                .read_json_namespace(crate::storage::schema::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE)
                .unwrap();
            assert!(original_transcripts.iter().any(|(_, value)| {
                serde_json::from_value::<bm_core::memory::TranscriptTurnHeader>(value.clone())
                    .is_ok_and(|header| {
                        header.mounted_subject_id == a.subject_id()
                            && header.learning_evidence.is_some()
                    })
            }));
            for changed_field in ["body", "host_ref", "lifecycle"] {
                // Produce a completely valid alternative archive through the
                // real public runtime; no stale search/catalog hashes can
                // reject the fixture before the retained-source boundary.
                let alternative =
                    StorePlatform::open(crate::StoreBackendConfig::in_memory(profile).unwrap())
                        .unwrap();
                let alternate_runtime = shared_source_runtime(&alternative, "pfi2-agent", false);
                for id in ["shared-method-a", "shared-method-b"] {
                    let mut turn = request(&alternate_runtime, id).turn;
                    turn.conversation.chat_id = alternate_runtime.scope().chat_id.clone();
                    turn.conversation.conversation_id =
                        Some(alternate_runtime.scope().chat_id.clone());
                    let mut host_refs = Vec::new();
                    if changed_field == "body" {
                        turn.input_messages
                            .first_mut()
                            .unwrap()
                            .content
                            .push_str(" synthetic archive replacement");
                    } else if changed_field == "host_ref" {
                        host_refs.push(HostOpaqueRef {
                            host_kind: "synthetic-host".into(),
                            business_ref_type: "synthetic-record".into(),
                            business_ref_id: "changed-reference".into(),
                            relation: HostRefRelation::Related,
                            visibility: HostRefVisibility::HostUi,
                            label: None,
                        });
                    }
                    alternate_runtime
                        .commit_transcript(crate::MemoryTranscriptCommitRequest { turn, host_refs })
                        .unwrap();
                }
                if changed_field == "lifecycle" {
                    alternate_runtime
                        .request_transcript_lifecycle(crate::MemoryTranscriptLifecycleRequest {
                            memory_space_id: alternate_runtime.memory_space_id().into(),
                            channel_id: alternate_runtime.scope().channel.clone(),
                            conversation_id: alternate_runtime.scope().chat_id.clone(),
                            turn_id: None,
                            transition: TranscriptLifecycleTransition::Archive,
                            reason: "synthetic alternative archive lifecycle".into(),
                        })
                        .unwrap();
                }
                let changed_archive = export(&alternative);
                let before = image(&platform);
                let error = import(&platform, changed_archive)
                    .expect_err("archive cannot rewrite an existing transcript source");
                let Error::Other { source, .. } = error else {
                    panic!("{backend}/{changed_field}: expected typed source conflict: {error:?}")
                };
                assert_eq!(
                    source.downcast_ref::<crate::MemorySpaceImportConflict>(),
                    Some(&crate::MemorySpaceImportConflict::ExistingTranscriptDiffers),
                    "{backend}/{changed_field}",
                );
                assert_eq!(image(&platform), before, "{backend}/{changed_field}");
            }
            let prior_roots = platform
                .read_json_namespace(
                    crate::runtime::recall_store::PROCEDURAL_SOURCE_DEPENDENTS_NAMESPACE,
                )
                .unwrap();
            let prior_subjects = platform
                .read_json_namespace(
                    crate::runtime::recall_store::PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
                )
                .unwrap();
            import(&platform, original.clone())
                .expect("identical archive preserves target authority");
            assert_eq!(
                platform
                    .read_json_namespace(
                        crate::storage::schema::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE
                    )
                    .unwrap(),
                original_transcripts,
                "same-store restore must preserve the actual complete evidence record"
            );
            assert_eq!(
                platform
                    .read_json_namespace(
                        crate::runtime::recall_store::PROCEDURAL_SOURCE_DEPENDENTS_NAMESPACE
                    )
                    .unwrap(),
                prior_roots
            );
            assert_eq!(
                platform
                    .read_json_namespace(
                        crate::runtime::recall_store::PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE
                    )
                    .unwrap(),
                prior_subjects,
                "identical sources cannot advance subject epochs"
            );
            let shared_scope = crate::MemoryArchiveScope::subject(
                a.memory_space_id(),
                system_governor_subject_id("pfi2-owner"),
            )
            .unwrap();
            let shared_export = |store: &StorePlatform| {
                crate::export_memory_space_from_platform_with_budget(
                    store,
                    crate::MemorySpaceExportRequest {
                        scope: shared_scope.clone(),
                        private_material_policy:
                            crate::MemorySpacePrivateMaterialPolicy::IncludePrivate,
                    },
                    None,
                )
                .unwrap()
                .archive
            };
            let shared_import = |store: &StorePlatform, archive| {
                crate::import_memory_space_from_platform_with_budget(
                    store,
                    crate::MemorySpaceImportRequest {
                        scope: shared_scope.clone(),
                        expected_private_material_policy:
                            crate::MemorySpacePrivateMaterialPolicy::IncludePrivate,
                        archive,
                    },
                    None,
                )
            };
            let donor = StorePlatform::open(crate::StoreBackendConfig::in_memory(profile).unwrap())
                .unwrap();
            donor
                .initialize_subject_registry(a.subject_registry().clone())
                .unwrap();
            import(&donor, original.clone()).unwrap();
            let donor_records = donor
                .read_json_namespace(crate::storage::schema::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE)
                .unwrap();
            assert!(!donor_records.is_empty());
            assert!(
                donor_records.iter().all(|(_, value)| {
                    serde_json::from_value::<bm_core::memory::TranscriptTurnHeader>(value.clone())
                        .is_ok_and(|header| {
                            header.learning_evidence.is_none()
                                && header
                                    .settled_summary
                                    .as_ref()
                                    .is_none_or(|s| s.tool_observations.is_empty())
                        })
                }),
                "a fresh target cannot inherit the source store's execution authority"
            );
            assert!(donor
                .read_json_namespace(
                    crate::runtime::recall_store::PROCEDURAL_PRODUCER_HEAD_NAMESPACE
                )
                .unwrap()
                .is_empty());
            let original_shared = shared_export(&platform);
            shared_import(&donor, original_shared.clone()).unwrap();
            let donor_runtime = shared_source_runtime(&donor, "pfi2-agent", false);
            if change == "archive_delete" {
                donor_runtime
                    .write(MemoryWriteRequest::GovernedEvidenceDocuments {
                        mutations: ["shared-method-a", "shared-method-b"]
                            .into_iter()
                            .map(|id| MemoryEvidenceDocumentMutation::Delete {
                                owner: bm_core::memory::GovernedOwnerRevisionRef::try_new(
                                    bm_core::memory::GovernedMemoryOwnerRef::new(
                                        bm_core::memory::GovernedMemoryOwnerPlane::EvidenceDocument,
                                        id,
                                    ),
                                    1,
                                )
                                .unwrap(),
                                scope: bm_core::memory::EvidenceDocumentScope::SpaceShared,
                            })
                            .collect(),
                    })
                    .unwrap();
            } else {
                donor_runtime
                    .write(shared_sources(&donor_runtime, 2))
                    .unwrap();
            }
            shared_import(&platform, shared_export(&donor))
                .expect("changed archive closes retained target dependents");
            let after = image(&platform);
            assert!(
                shared_import(&platform, original_shared).is_err(),
                "old archive must not resurrect or roll back a source identity"
            );
            assert_eq!(
                image(&platform),
                after,
                "rejected archive cannot partly replace root/job/material/event"
            );
        }
        let roots = platform
            .read_json_namespace(
                crate::runtime::recall_store::PROCEDURAL_SOURCE_DEPENDENTS_NAMESPACE,
            )
            .unwrap();
        assert!(!roots.is_empty());
        for (_, value) in &roots {
            let root: ProceduralSourceDependentsRootV1 =
                serde_json::from_value(value.clone()).unwrap();
            root.validate().unwrap();
            assert_eq!(
                root.dependents
                    .iter()
                    .map(|item| item.scope.mounted_subject_id.clone())
                    .collect_btree_set(),
                [
                    default_agent_subject_id("pfi2-agent"),
                    default_agent_subject_id("pfi2-agent-b")
                ]
                .into_iter()
                .collect()
            );
        }
        let check = |platform: &StorePlatform| {
            for (key, epoch) in &subject_epochs {
                let root: ProceduralSubjectValidityRootV1 = serde_json::from_value(
                    platform
                        .read_json_docs_by_keys(
                            crate::runtime::recall_store::PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
                            std::slice::from_ref(key),
                        )
                        .unwrap()
                        .pop()
                        .unwrap()
                        .1,
                )
                .unwrap();
                assert_eq!(
                    root.validity_epoch,
                    epoch + 1,
                    "two changed sources must cause exactly one subject epoch"
                );
                assert!(!root
                    .permits_learning_reads(MAX_PROCEDURAL_SUBJECT_SCOPES)
                    .unwrap());
                let job = platform
                    .procedural_store()
                    .read_job(&root.retained_work.last().unwrap().job_id)
                    .unwrap()
                    .unwrap();
                let ProceduralLearningWorkV1::Reconcile { source } = job.work else {
                    panic!("source change must create real reconciliation work")
                };
                let ProceduralReconciliationTriggerV1::SourceChange { changes, .. } =
                    source.trigger
                else {
                    panic!("wrong cause")
                };
                assert_eq!(
                    changes
                        .iter()
                        .map(|change| change.owner_ref.owner_id.as_str())
                        .collect::<Vec<_>>(),
                    vec!["shared-method-a", "shared-method-b"]
                );
            }
        };
        check(&platform);
        drop(a);
        let platform = if backend != "memory" {
            drop(platform);
            let reopened = StorePlatform::open(config).unwrap();
            check(&reopened);
            assert_eq!(
                reopened
                    .read_json_namespace(
                        crate::runtime::recall_store::PROCEDURAL_SOURCE_DEPENDENTS_NAMESPACE
                    )
                    .unwrap(),
                roots
            );
            reopened
        } else {
            platform
        };
        if change != "write" {
            for agent in ["pfi2-agent", "pfi2-agent-b"] {
                let memory = shared_source_runtime(&platform, agent, false);
                let mut completed = false;
                for _ in 0..64 {
                    let job = memory
                        .discover_procedural_feedback_jobs(memory.governance_now_secs())
                        .unwrap()
                        .due
                        .filter(|job| {
                            matches!(job.work, ProceduralLearningWorkV1::Reconcile { .. })
                        })
                        .expect("archive reconciliation must remain discoverable after reopen");
                    let claimed = memory
                        .claim_due_procedural_feedback_job(
                            &job.job_id,
                            "archive-worker",
                            1_800_000_060,
                        )
                        .unwrap();
                    let page = memory
                        .run_claimed_procedural_reconciliation_job(&claimed, "archive-worker")
                        .unwrap_or_else(|error| {
                            panic!("{backend}/{change}/{agent} archive reconciliation: {error:?}")
                        });
                    if page.completed {
                        completed = true;
                        break;
                    }
                }
                assert!(
                    completed,
                    "archive source withdrawal must complete actual bounded work"
                );
            }
        }
    }
}

#[path = "pfi2_intake_authority_tests_part2.rs"]
mod part2;

#[path = "scheduling.rs"]
mod scheduling;

#[path = "learning_intake_consolidation_tests.rs"]
mod learning_intake_consolidation_tests;
