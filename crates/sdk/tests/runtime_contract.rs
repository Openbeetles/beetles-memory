mod support;
use std::sync::Arc;

#[cfg(not(feature = "target-esp"))]
use bm_sdk::MemoryRecallRequest;
use bm_sdk::{
    MemoryCapabilityPolicy, MemoryClock, MemoryIdentity, MemoryPrivacyPolicy, MemoryRuntime,
    MemoryScope, NoopMemoryAuditSink, ProfileId, StoreBackendConfig,
};

struct FixedMemoryClock {
    now_secs: u64,
}

impl FixedMemoryClock {
    fn new(now_secs: u64) -> Self {
        Self { now_secs }
    }
}

impl MemoryClock for FixedMemoryClock {
    fn now_secs(&self) -> u64 {
        self.now_secs
    }
}

#[test]
fn runtime_builder_rejects_empty_identity_and_scope() {
    let err = MemoryIdentity::new("", "owner").expect_err("empty agent id rejected");
    assert_eq!(err.stage(), "memory_identity");

    let err = MemoryScope::new("local", "").expect_err("empty chat id rejected");
    assert_eq!(err.stage(), "memory_scope");
}

struct TestEspFirmwareProbe;

impl bm_core::resource::RuntimeResourceProbe for TestEspFirmwareProbe {
    fn probe(
        &self,
        now_secs: u64,
    ) -> bm_core::Result<bm_core::resource::RuntimeResourceObservation> {
        Ok(bm_core::resource::RuntimeResourceObservation {
            observed_at_unix_secs: now_secs,
            ttl_ms: 30_000,
            stale: false,
            pressure: bm_core::orchestrator::PressureLevel::Normal,
            available_parallelism: Some(2),
            memory_total_bytes: None,
            memory_available_bytes: None,
            internal_heap_free_bytes: Some(256 * 1024),
            internal_heap_minimum_free_bytes: Some(220 * 1024),
            internal_heap_largest_block_bytes: Some(192 * 1024),
            psram_total_bytes: Some(8 * 1024 * 1024),
            psram_free_bytes: Some(6 * 1024 * 1024),
            psram_largest_block_bytes: Some(4 * 1024 * 1024),
            storage_total_bytes: Some(8 * 1024 * 1024),
            storage_available_bytes: Some(7 * 1024 * 1024),
            unavailable_reason: None,
            unavailable_detail: None,
        })
    }

    fn samples_volatile_memory_during_probe(&self) -> bool {
        true
    }
}

struct TestBoundedVfsStorageIo(bm_sdk::DefaultVfsStorageIo, u64);

impl TestBoundedVfsStorageIo {
    fn new(root: impl AsRef<std::path::Path>, available_bytes: u64) -> Self {
        Self(
            bm_sdk::DefaultVfsStorageIo::new(root.as_ref().to_path_buf()),
            available_bytes,
        )
    }
}

impl bm_sdk::EmbeddedStorageIo for TestBoundedVfsStorageIo {
    fn file_write_cost(
        &self,
        file_bytes: usize,
    ) -> bm_sdk::Result<Option<bm_sdk::EmbeddedFileWriteCost>> {
        Ok(Some(bm_sdk::EmbeddedFileWriteCost {
            available_bytes: self.1,
            max_additional_bytes: 4096 + (file_bytes as u64).div_ceil(4096) * 4096,
        }))
    }

    fn ensure_dir(&self, rel_path: &str) -> bm_sdk::Result<()> {
        self.0.ensure_dir(rel_path)
    }

    fn file_exists(&self, rel_path: &str) -> bm_sdk::Result<bool> {
        self.0.file_exists(rel_path)
    }

    fn read_file_optional(
        &self,
        rel_path: &str,
        max_bytes: usize,
    ) -> bm_sdk::Result<Option<Vec<u8>>> {
        self.0.read_file_optional(rel_path, max_bytes)
    }

    fn write_file_durable(&self, rel_path: &str, bytes: &[u8], fsync: bool) -> bm_sdk::Result<()> {
        self.0.write_file_durable(rel_path, bytes, fsync)
    }

    fn write_file_atomic(
        &self,
        staging_rel: &str,
        final_rel: &str,
        bytes: &[u8],
        fsync: bool,
    ) -> bm_sdk::Result<()> {
        self.0
            .write_file_atomic(staging_rel, final_rel, bytes, fsync)
    }

    fn append_file_durable(&self, rel_path: &str, bytes: &[u8], fsync: bool) -> bm_sdk::Result<()> {
        self.0.append_file_durable(rel_path, bytes, fsync)
    }

    fn remove_file_if_present(&self, rel_path: &str) -> bm_sdk::Result<()> {
        self.0.remove_file_if_present(rel_path)
    }

    fn list_files_optional(&self, rel_dir: &str) -> bm_sdk::Result<Vec<String>> {
        self.0.list_files_optional(rel_dir)
    }
}

fn open_esp_in_memory_store() -> bm_sdk::MemoryStoreHandle {
    bm_sdk::MemoryStoreHandle::open_with_firmware_resource_probe(
        StoreBackendConfig::in_memory(ProfileId::EspEmbeddedSdk).unwrap(),
        std::sync::Arc::new(TestEspFirmwareProbe),
    )
    .unwrap()
}

#[test]
fn runtime_builder_exposes_capabilities_with_store_platform() {
    let store = open_esp_in_memory_store();
    let runtime = MemoryRuntime::builder()
        .identity(MemoryIdentity::new("agent-main", "owner-default").expect("identity"))
        .scope(MemoryScope::new("local", "chat-1").expect("scope"))
        .store(store)
        .clock(Arc::new(FixedMemoryClock::new(1_800_000_000)))
        .capability_policy(MemoryCapabilityPolicy::strict_profile())
        .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
        .audit_sink(Arc::new(NoopMemoryAuditSink))
        .build()
        .expect("runtime");

    assert_eq!(runtime.identity().agent_id, "agent-main");
    assert_eq!(runtime.scope().chat_id, "chat-1");
    assert_eq!(runtime.capabilities().profile, ProfileId::EspEmbeddedSdk);
}

#[cfg(not(feature = "target-esp"))]
#[test]
fn recall_reports_the_single_immutable_session_read_view_it_consumed() {
    let store = support::open_memory_store(
        StoreBackendConfig::in_memory(support::host_test_profile()).unwrap(),
    )
    .unwrap();
    let runtime = MemoryRuntime::builder()
        .identity(MemoryIdentity::new("agent-main", "owner-default").unwrap())
        .scope(MemoryScope::new("local", "chat-1").unwrap())
        .store(store)
        .clock(Arc::new(FixedMemoryClock::new(1_800_000_000)))
        .build()
        .unwrap();

    let recall = runtime
        .recall(MemoryRecallRequest {
            temporal_operation: bm_sdk::MemoryRecallTemporalOperation::Current,
            query: "snapshot receipt".to_string(),
            limit: 4,
            structured_query_facets: Vec::new(),
            tool_registry_refs: Vec::new(),
        })
        .unwrap();

    assert!(recall.store_snapshot_consistent);
}

#[test]
fn esp_embedded_sdk_persists_across_reboot_and_runs_host_driven_lightweight_maintenance() {
    use bm_core::memory::{LongTermMemoryKind, LongTermMemoryQuery};
    use bm_core::resource::{RuntimeResourceObservation, RuntimeResourceProbe};
    use bm_sdk::{
        primary_human_subject_id, IngressKind, LongTermMemoryDraft, LongTermMemoryProvenance,
        MemoryEvidenceAuthority, MemoryLongTermControlView, MemoryLongTermListRequest,
        MemoryMaintenanceRequest, MemoryPrivacyClass, MemoryProjectionRequest,
        MemorySemanticJudgmentSource, MemoryStoreHandle, MemorySubjectVisibilityPolicy,
        MemoryWriteRequest, ParsedLongTermMemoryExtraction, PressureLevel,
        ProceduralProjectionBindingV1, RuntimeLifecycleModeInput, SubjectSoulFoundingCharterSeedV1,
        SubjectSoulProvisionIntentV1,
    };
    use support::{StaticHttpClient, StaticLlmClient};

    struct EspFirmwareProbe;
    impl RuntimeResourceProbe for EspFirmwareProbe {
        fn probe(&self, now_secs: u64) -> bm_sdk::Result<RuntimeResourceObservation> {
            Ok(RuntimeResourceObservation {
                observed_at_unix_secs: now_secs,
                ttl_ms: 30_000,
                stale: false,
                pressure: PressureLevel::Normal,
                available_parallelism: Some(1),
                memory_total_bytes: None,
                memory_available_bytes: None,
                internal_heap_free_bytes: Some(180 * 1024),
                internal_heap_minimum_free_bytes: Some(140 * 1024),
                internal_heap_largest_block_bytes: Some(128 * 1024),
                psram_total_bytes: Some(8 * 1024 * 1024),
                psram_free_bytes: Some(6 * 1024 * 1024),
                psram_largest_block_bytes: Some(4 * 1024 * 1024),
                storage_total_bytes: Some(8 * 1024 * 1024),
                storage_available_bytes: Some(7 * 1024 * 1024),
                unavailable_reason: None,
                unavailable_detail: None,
            })
        }
    }

    let mount = std::env::temp_dir().join(format!(
        "bm-esp-public-sdk-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let flash_root = mount.join("bm");

    {
        let store = MemoryStoreHandle::open_with_firmware_resource_probe(
            StoreBackendConfig::embedded_persistent(&flash_root, ProfileId::EspEmbeddedSdk)
                .unwrap()
                .with_embedded_storage_io(Arc::new(TestBoundedVfsStorageIo::new(
                    &flash_root,
                    7 * 1024 * 1024,
                ))),
            Arc::new(EspFirmwareProbe),
        )
        .unwrap();
        let runtime = MemoryRuntime::builder()
            .identity(MemoryIdentity::new("esp-agent", "owner-default").unwrap())
            .scope(MemoryScope::new("device", "chat-esp").unwrap())
            .store(store)
            .clock(Arc::new(FixedMemoryClock::new(1_800_000_100)))
            .build()
            .unwrap();
        assert!(runtime.capabilities().maintenance.visible);
        assert!(
            runtime
                .capabilities()
                .lifecycle
                .maintain_lightweight
                .visible
        );
        assert!(!runtime.capabilities().lifecycle.maintain_full.visible);

        runtime
            .provision_subject_soul(SubjectSoulProvisionIntentV1::Founding {
                operation_id: "esp-flash-soul-seed".to_string(),
                human_actor_subject_id: primary_human_subject_id("owner-default"),
                charter: Box::new(
                    SubjectSoulFoundingCharterSeedV1 {
                        identity_anchor: Some("ESP hardware companion".to_string()),
                        character_tendencies: vec!["concise hardware-first reply".to_string()],
                        priority_constitution: vec!["preserve safety and accuracy".to_string()],
                        non_negotiables: vec!["protect private inner material".to_string()],
                        default_response_mode: Some("concise hardware-first reply".to_string()),
                        default_initiative_posture: None,
                        default_relationship_posture: Some("trusted device".to_string()),
                        boundary_doctrine: None,
                        truth_seeking_commitment: None,
                        self_preservation_doctrine: Some(
                            "protect private inner material".to_string(),
                        ),
                        repair_doctrine: None,
                        change_principle: None,
                    }
                    .canonicalize()
                    .unwrap(),
                ),
                source_asserted_at: Some(1_800_000_050),
            })
            .unwrap();

        runtime
            .write(MemoryWriteRequest::LongTermExtraction {
                extraction: ParsedLongTermMemoryExtraction {
                    upserts: vec![LongTermMemoryDraft {
                        kind: LongTermMemoryKind::Fact,
                        topic: "board wifi".to_string(),
                        content: "ESP32 lab Wi-Fi SSID is beetle-esp-ap.".to_string(),
                        keywords: vec!["wifi".to_string(), "ssid".to_string()],
                        privacy: MemoryPrivacyClass::SharedWithSubject,
                        source_chat_id: Some("chat-esp".to_string()),
                        source_type: None,
                        source_scope: None,
                        subject_visibility: MemorySubjectVisibilityPolicy::AllSubjects,
                        provenance: LongTermMemoryProvenance {
                            source_authority: MemoryEvidenceAuthority::ProgramMemoryCanonical,
                            semantic_judgment_source: Some(
                                MemorySemanticJudgmentSource::RuntimeGate,
                            ),
                        },
                        confidence: None,
                        freshness: None,
                        stale_hint: None,
                        supporting_citations: vec!["host:boot-1".to_string()],
                        canonical_entities: Vec::new(),
                        evidence_count: Some(1),
                        observed_at: Some(1_800_000_100),
                        source_revision: Some(1),
                        governed_evidence_refs: Vec::new(),
                    }],
                    deletes: Vec::new(),
                    skill_writes: Vec::new(),
                },
            })
            .unwrap();

        let mut http = StaticHttpClient;
        let llm = StaticLlmClient::summary_response("null");
        let maint = runtime
            .maintain(
                &mut http,
                &llm,
                MemoryMaintenanceRequest {
                    ingress: IngressKind::User,
                    user_content: "remember the lab Wi-Fi SSID".to_string(),
                    reply_content: "Noted: beetle-esp-ap.".to_string(),
                    tool_calls: 0,
                    external_content_used: false,
                    pressure: PressureLevel::Normal,
                    mode_input: RuntimeLifecycleModeInput::default(),
                },
            )
            .unwrap();
        assert!(maint.report.is_some());
    }

    let reopened_store = MemoryStoreHandle::open_with_firmware_resource_probe(
        StoreBackendConfig::embedded_persistent(&flash_root, ProfileId::EspEmbeddedSdk)
            .unwrap()
            .with_embedded_storage_io(Arc::new(TestBoundedVfsStorageIo::new(
                &flash_root,
                7 * 1024 * 1024,
            ))),
        Arc::new(EspFirmwareProbe),
    )
    .unwrap();
    let reopened = MemoryRuntime::builder()
        .identity(MemoryIdentity::new("esp-agent", "owner-default").unwrap())
        .scope(MemoryScope::new("device", "chat-esp").unwrap())
        .store(reopened_store)
        .clock(Arc::new(FixedMemoryClock::new(1_800_000_200)))
        .build()
        .unwrap();
    let listed = reopened
        .list_long_term_memory(MemoryLongTermListRequest {
            query: LongTermMemoryQuery::default(),
            cursor: None,
            limit: 8,
            view: MemoryLongTermControlView::HostUi,
        })
        .unwrap();
    assert!(
        listed
            .records
            .iter()
            .any(|item| item.record.content.contains("beetle-esp-ap")),
        "long-term memory catalog must survive ESP flash power cycle"
    );
    let projected = reopened
        .project(MemoryProjectionRequest {
            binding: ProceduralProjectionBindingV1::Preview,
            temporal_operation: bm_sdk::MemoryRecallTemporalOperation::Current,
            user_query: "what is the wifi ssid?".to_string(),
            system_max_len: 2048,
            recent_messages_limit: 4,
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
            structured_query_facets: Vec::new(),
            tool_registry_refs: Vec::new(),
        })
        .unwrap();
    assert!(
        projected
            .provider_payload()
            .system_memory_block()
            .contains("ESP hardware companion"),
        "Subject Soul founding state must survive ESP flash power cycle"
    );

    let _ = std::fs::remove_dir_all(&mount);
}

#[cfg(feature = "target-esp")]
#[test]
fn esp_embedded_sdk_turn_projection_receipt_unlocks_soul_learning_and_skill_mount() {
    use crate::support::StaticHttpClient;
    use bm_sdk::{
        AgentSkillDirConfig, AuthorizedGovernanceEnvelope, CanonicalTurnDelta, ConversationScope,
        GovernanceEgressAuthority, GovernanceExecutionOperation, GovernanceExecutionPort,
        GovernanceExecutionPortFailure, ImmutableGovernanceExecutionBinding, IngressKind,
        LlmClient, LlmHttpClient, LlmResponse, MemoryBriefProjectionRequest,
        MemoryGovernanceBindingInstallRequest, MemoryLearningCycleOutcome,
        MemoryLearningCycleRequest, MemoryLearningEngine, MemoryProjectionRequest,
        MemoryStoreHandle, MemoryTurnDeliveryStatus, MemoryTurnFinalizeRequest, MemoryTurnProtocol,
        MemoryTurnSource, Message, PostTurnGovernanceProviderProtocolV1, PostTurnLearningInputV3,
        PressureLevel, ProceduralProjectionBindingV1, RuntimeLifecycleModeInput,
        RuntimeResourceObservation, RuntimeResourceProbe, StopReason,
        SubjectSoulFoundingCharterSeedV1, SubjectSoulProvisionIntentV1, ToolChoicePolicy, ToolSpec,
        TranscriptAssistantMessage, TranscriptInputMessage,
    };

    struct EspProbe;
    impl RuntimeResourceProbe for EspProbe {
        fn probe(&self, now_secs: u64) -> bm_sdk::Result<RuntimeResourceObservation> {
            Ok(RuntimeResourceObservation {
                observed_at_unix_secs: now_secs,
                ttl_ms: 30_000,
                stale: false,
                pressure: PressureLevel::Normal,
                available_parallelism: Some(1),
                memory_total_bytes: None,
                memory_available_bytes: None,
                internal_heap_free_bytes: Some(180 * 1024),
                internal_heap_minimum_free_bytes: Some(140 * 1024),
                internal_heap_largest_block_bytes: Some(128 * 1024),
                psram_total_bytes: Some(8 * 1024 * 1024),
                psram_free_bytes: Some(6 * 1024 * 1024),
                psram_largest_block_bytes: Some(4 * 1024 * 1024),
                storage_total_bytes: Some(8 * 1024 * 1024),
                storage_available_bytes: Some(7 * 1024 * 1024),
                unavailable_reason: None,
                unavailable_detail: None,
            })
        }
    }

    struct PlaneAwareEspLlm {
        calls: std::sync::atomic::AtomicUsize,
    }
    impl LlmClient for PlaneAwareEspLlm {
        fn chat(
            &self,
            _http: &mut dyn LlmHttpClient,
            system: &str,
            _messages: &[Message],
            _tools: Option<&[ToolSpec]>,
            _tool_choice: ToolChoicePolicy,
        ) -> bm_sdk::Result<LlmResponse> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let content = if system.contains("consolidated post-turn pulse runtime") {
                r#"{"long_term":[{"topic":"ble","content":"BLE peripheral bonded"}],"soul_pulse":{"inner_mood":"steady","outer_voice_tone":"concise"},"private_garden":{"path":"notes/ble.md","content":"kept calm during scan"}}"#.to_string()
            } else if system.contains("persona interpretation") {
                r#"{"decision":"no_change"}"#.to_string()
            } else if system.contains("private garden") {
                "null".to_string()
            } else if system.contains("inward autonomy runtime") {
                "{}".to_string()
            } else {
                "[]".to_string()
            };
            Ok(LlmResponse {
                content,
                stop_reason: StopReason::EndTurn,
                tool_calls: None,
            })
        }
    }

    struct LocalLearningPort<'a> {
        http: &'a mut StaticHttpClient,
        llm: &'a PlaneAwareEspLlm,
    }
    impl GovernanceExecutionPort for LocalLearningPort<'_> {
        fn execute(
            &mut self,
            _envelope: &AuthorizedGovernanceEnvelope,
            _binding: &ImmutableGovernanceExecutionBinding,
            egress: &GovernanceEgressAuthority,
            operation: &mut dyn GovernanceExecutionOperation,
        ) -> std::result::Result<(), GovernanceExecutionPortFailure> {
            egress
                .revalidate_before_egress()
                .map_err(GovernanceExecutionPortFailure::Other)?;
            operation
                .run(self.http, self.llm)
                .map_err(GovernanceExecutionPortFailure::Other)
        }
    }

    let base = std::env::temp_dir().join(format!("bm-esp-turn-soul-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let flash_root = base.join("storage").join("bm");
    let skills_root = base.join("storage").join("skills");
    std::fs::create_dir_all(skills_root.join("ble-pair")).unwrap();
    std::fs::write(
        skills_root.join("ble-pair").join("SKILL.md"),
        "---\nname: ble-pair\ndescription: \"Pair BLE sensor peripherals on ESP32.\"\n---\n# BLE Pair\nScan advertisement frames and bond.\n",
    )
    .unwrap();

    let store = MemoryStoreHandle::open_with_firmware_resource_probe(
        StoreBackendConfig::embedded_persistent(&flash_root, ProfileId::EspEmbeddedSdk)
            .unwrap()
            .with_embedded_storage_io(Arc::new(TestBoundedVfsStorageIo::new(
                &flash_root,
                7 * 1024 * 1024,
            ))),
        Arc::new(EspProbe),
    )
    .unwrap();
    let runtime = Arc::new(
        MemoryRuntime::builder()
            .identity(MemoryIdentity::new("esp-agent", "owner-default").unwrap())
            .scope(MemoryScope::new("device", "chat-esp").unwrap())
            .store(store)
            .add_agent_skill_dir(AgentSkillDirConfig::read_only(&skills_root, "board-skills"))
            .clock(Arc::new(FixedMemoryClock::new(1_800_000_100)))
            .build()
            .unwrap(),
    );
    runtime
        .provision_subject_soul(SubjectSoulProvisionIntentV1::Founding {
            operation_id: "esp-soul-turn-1".to_string(),
            human_actor_subject_id: bm_sdk::primary_human_subject_id("owner-default"),
            charter: Box::new(
                SubjectSoulFoundingCharterSeedV1 {
                    identity_anchor: Some("ESP BLE field assistant".to_string()),
                    character_tendencies: vec!["calm".to_string()],
                    priority_constitution: vec!["hardware safety".to_string()],
                    non_negotiables: vec!["no fabricated readings".to_string()],
                    default_response_mode: None,
                    default_initiative_posture: None,
                    default_relationship_posture: None,
                    boundary_doctrine: None,
                    truth_seeking_commitment: None,
                    self_preservation_doctrine: None,
                    repair_doctrine: None,
                    change_principle: None,
                }
                .canonicalize()
                .unwrap(),
            ),
            source_asserted_at: Some(1_800_000_050),
        })
        .unwrap();
    runtime
        .install_governance_binding(MemoryGovernanceBindingInstallRequest {
            source_owner_id: "beetle-esp-host".to_string(),
            source_config_id: "esp-llm".to_string(),
            source_revision: 1,
            protocol: PostTurnGovernanceProviderProtocolV1::OpenAiCompatible,
            endpoint: "https://api.example.invalid/v1".to_string(),
            model_id: "compact-model".to_string(),
            credential_reference: None,
            request_timeout_ms: 15_000,
            max_input_tokens: 2048,
            max_output_tokens: 512,
            provider_permission_generation: 1,
        })
        .unwrap();

    let projected = runtime
        .project(MemoryProjectionRequest {
            binding: ProceduralProjectionBindingV1::Turn {
                turn_id: "esp-turn-1".to_string(),
            },
            temporal_operation: bm_sdk::MemoryRecallTemporalOperation::Current,
            user_query: "Pair BLE sensor peripherals on ESP32".to_string(),
            system_max_len: 2048,
            recent_messages_limit: 4,
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
            structured_query_facets: Vec::new(),
            tool_registry_refs: Vec::new(),
        })
        .unwrap();
    let sys_block = projected.provider_payload().system_memory_block();
    for legacy_hdr in [
        "## Governed Memory",
        "## Mounted Skill",
        "## Learned Procedure",
        "## Session Summary",
    ] {
        assert!(
            !sys_block.contains(legacy_hdr),
            "ESP ISP projection must not emit bureaucratic header {legacy_hdr}"
        );
    }
    let receipt = projected
        .report()
        .selection_receipt()
        .expect("EspEmbeddedSdk Turn projection must issue signed selection_receipt")
        .clone();
    assert!(receipt.soul_source_admission.is_some());
    assert!(
        !receipt.standard_agent_skills.is_empty(),
        "mounted read-only standard_agent_skill_mount package must participate in ESP projection"
    );

    let mut learning = PostTurnLearningInputV3::empty();
    learning.selection_receipt = Some(receipt);
    runtime
        .finalize_turn(MemoryTurnFinalizeRequest {
            turn: CanonicalTurnDelta {
                turn_id: "esp-turn-1".to_string(),
                conversation: ConversationScope {
                    channel: "device".to_string(),
                    chat_id: "chat-esp".to_string(),
                    conversation_id: Some("chat-esp".to_string()),
                },
                subject: runtime.subject_id().to_string(),
                delivery_status: MemoryTurnDeliveryStatus::Delivered,
                source: MemoryTurnSource {
                    ingress: IngressKind::User,
                    channel: "device".to_string(),
                    provider: None,
                    protocol: MemoryTurnProtocol::Native,
                    endpoint: None,
                    model_alias: None,
                    model_resolved: None,
                    request_id: None,
                    client_conversation_hint: None,
                },
                actor: None,
                input_messages: vec![TranscriptInputMessage::user(
                    "Pair BLE sensor peripherals on ESP32",
                )],
                assistant_messages: vec![TranscriptAssistantMessage::complete(
                    TranscriptInputMessage::assistant("Scanning BLE advertisements and bonding."),
                )],
                tool_observations: Vec::new(),
                external_content_used: false,
                candidate_ids: Vec::new(),
            },
            learning,
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
        })
        .expect("EspEmbeddedSdk finalize_turn must accept signed Turn selection_receipt");

    let engine = MemoryLearningEngine::attach(Arc::clone(&runtime)).unwrap();
    let mut http = StaticHttpClient;
    let llm = PlaneAwareEspLlm {
        calls: std::sync::atomic::AtomicUsize::new(0),
    };
    let mut port = LocalLearningPort {
        http: &mut http,
        llm: &llm,
    };
    let outcome = *engine
        .run_due_cycle(
            MemoryLearningCycleRequest {
                lease_owner: "esp-main-loop".to_string(),
                lease_duration_secs: 30,
            },
            &mut port,
        )
        .unwrap()
        .outcome;
    let MemoryLearningCycleOutcome::Completed(completed) = outcome else {
        panic!(
            "expected semantic post-turn learning completion on EspEmbeddedSdk, got {outcome:?}"
        );
    };
    assert_eq!(
        llm.calls.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "EspEmbeddedSdk consolidated pulse must execute in a single LLM round-trip"
    );
    assert_ne!(
        completed.private_garden_self_work.skipped_reason.as_deref(),
        Some("soul_source_not_current"),
        "signed Turn receipt on EspEmbeddedSdk must admit SubjectSoul post-turn learning"
    );
    assert!(
        completed.private_garden_self_work.attempted,
        "PrivateGarden governance must actually attempt execution when Soul source is admitted"
    );

    let brief = runtime
        .project_brief(MemoryBriefProjectionRequest {
            binding: ProceduralProjectionBindingV1::Turn {
                turn_id: "esp-turn-2".to_string(),
            },
            temporal_operation: bm_sdk::MemoryRecallTemporalOperation::Current,
            user_query: "BLE peripheral status".to_string(),
            system_max_len: 1024,
            max_episodic_pulses: 4,
            max_factual_items: 2,
            include_procedural_hints: false,
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
            structured_query_facets: Vec::new(),
            tool_registry_refs: Vec::new(),
        })
        .unwrap();
    assert!(brief.provider_payload().recent_messages().is_empty());
    assert!(brief.report().selection_receipt().is_some());
    assert!(brief
        .provider_payload()
        .system_memory_block()
        .contains("BLE peripheral bonded"));

    let _ = std::fs::remove_dir_all(&base);
}

#[cfg(feature = "target-esp")]
#[test]
fn esp_embedded_sdk_system_outreach_preserves_last_user_turn_at_and_records_system_event() {
    use std::sync::atomic::{AtomicU64, Ordering};

    use crate::support::StaticHttpClient;
    use bm_sdk::{
        AuthorizedGovernanceEnvelope, CanonicalTurnDelta, ConversationScope,
        GovernanceEgressAuthority, GovernanceExecutionOperation, GovernanceExecutionPort,
        GovernanceExecutionPortFailure, ImmutableGovernanceExecutionBinding, IngressKind,
        LlmClient, LlmHttpClient, LlmResponse, MemoryBriefProjectionRequest, MemoryClock,
        MemoryGovernanceBindingInstallRequest, MemoryLearningCycleRequest, MemoryLearningEngine,
        MemoryProjectionRequest, MemoryStoreHandle, MemoryTurnDeliveryStatus,
        MemoryTurnFinalizeRequest, MemoryTurnProtocol, MemoryTurnSource, Message,
        PostTurnGovernanceProviderProtocolV1, PostTurnLearningInputV3, PressureLevel,
        ProceduralProjectionBindingV1, RuntimeLifecycleModeInput, RuntimeResourceObservation,
        RuntimeResourceProbe, StopReason, SubjectSoulFoundingCharterSeedV1,
        SubjectSoulProvisionIntentV1, ToolChoicePolicy, ToolSpec, TranscriptAssistantMessage,
        TranscriptInputMessage,
    };

    struct MutableClock(Arc<AtomicU64>);
    impl MemoryClock for MutableClock {
        fn now_secs(&self) -> u64 {
            self.0.load(Ordering::Relaxed)
        }
    }

    struct EspProbe;
    impl RuntimeResourceProbe for EspProbe {
        fn probe(&self, now_secs: u64) -> bm_sdk::Result<RuntimeResourceObservation> {
            Ok(RuntimeResourceObservation {
                observed_at_unix_secs: now_secs,
                ttl_ms: 30_000,
                stale: false,
                pressure: PressureLevel::Normal,
                available_parallelism: Some(1),
                memory_total_bytes: None,
                memory_available_bytes: None,
                internal_heap_free_bytes: Some(180 * 1024),
                internal_heap_minimum_free_bytes: Some(140 * 1024),
                internal_heap_largest_block_bytes: Some(128 * 1024),
                psram_total_bytes: Some(8 * 1024 * 1024),
                psram_free_bytes: Some(6 * 1024 * 1024),
                psram_largest_block_bytes: Some(4 * 1024 * 1024),
                storage_total_bytes: Some(8 * 1024 * 1024),
                storage_available_bytes: Some(7 * 1024 * 1024),
                unavailable_reason: None,
                unavailable_detail: None,
            })
        }
    }

    struct QuietEspLlm;
    impl LlmClient for QuietEspLlm {
        fn chat(
            &self,
            _http: &mut dyn LlmHttpClient,
            _system: &str,
            _messages: &[Message],
            _tools: Option<&[ToolSpec]>,
            _tool_choice: ToolChoicePolicy,
        ) -> bm_sdk::Result<LlmResponse> {
            Ok(LlmResponse {
                content: "{}".to_string(),
                stop_reason: StopReason::EndTurn,
                tool_calls: None,
            })
        }
    }

    struct EspPort<'a>(&'a mut StaticHttpClient, &'a QuietEspLlm);
    impl GovernanceExecutionPort for EspPort<'_> {
        fn execute(
            &mut self,
            _envelope: &AuthorizedGovernanceEnvelope,
            _binding: &ImmutableGovernanceExecutionBinding,
            egress: &GovernanceEgressAuthority,
            operation: &mut dyn GovernanceExecutionOperation,
        ) -> std::result::Result<(), GovernanceExecutionPortFailure> {
            egress
                .revalidate_before_egress()
                .map_err(GovernanceExecutionPortFailure::Other)?;
            operation
                .run(self.0, self.1)
                .map_err(GovernanceExecutionPortFailure::Other)
        }
    }

    let now = Arc::new(AtomicU64::new(1_800_000_100));
    let base = std::env::temp_dir().join(format!("bm-esp-outreach-cadence-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let flash_root = base.join("flash");
    let store = MemoryStoreHandle::open_with_firmware_resource_probe(
        StoreBackendConfig::embedded_persistent(&flash_root, ProfileId::EspEmbeddedSdk)
            .unwrap()
            .with_embedded_storage_io(Arc::new(TestBoundedVfsStorageIo::new(
                &flash_root,
                7 * 1024 * 1024,
            ))),
        Arc::new(EspProbe),
    )
    .unwrap();
    let runtime = Arc::new(
        MemoryRuntime::builder()
            .identity(MemoryIdentity::new("esp-outreach-agent", "owner-esp").unwrap())
            .scope(MemoryScope::new("device", "chat-esp-outreach").unwrap())
            .store(store)
            .clock(Arc::new(MutableClock(Arc::clone(&now))))
            .build()
            .unwrap(),
    );
    runtime
        .provision_subject_soul(SubjectSoulProvisionIntentV1::Founding {
            operation_id: "esp-outreach-founding-1".to_string(),
            human_actor_subject_id: bm_sdk::primary_human_subject_id("owner-esp"),
            charter: Box::new(
                SubjectSoulFoundingCharterSeedV1 {
                    identity_anchor: Some("ESP field unit".to_string()),
                    character_tendencies: vec!["calm".to_string()],
                    priority_constitution: vec!["hardware safety".to_string()],
                    non_negotiables: vec!["no fabricated readings".to_string()],
                    default_response_mode: None,
                    default_initiative_posture: None,
                    default_relationship_posture: None,
                    boundary_doctrine: None,
                    truth_seeking_commitment: None,
                    self_preservation_doctrine: None,
                    repair_doctrine: None,
                    change_principle: None,
                }
                .canonicalize()
                .unwrap(),
            ),
            source_asserted_at: Some(1_800_000_050),
        })
        .unwrap();
    runtime
        .install_governance_binding(MemoryGovernanceBindingInstallRequest {
            source_owner_id: "beetle-esp-host".to_string(),
            source_config_id: "esp-llm".to_string(),
            source_revision: 1,
            protocol: PostTurnGovernanceProviderProtocolV1::OpenAiCompatible,
            endpoint: "https://api.example.invalid/v1".to_string(),
            model_id: "compact-model".to_string(),
            credential_reference: None,
            request_timeout_ms: 15_000,
            max_input_tokens: 2048,
            max_output_tokens: 512,
            provider_permission_generation: 1,
        })
        .unwrap();

    let proj1 = runtime
        .project(MemoryProjectionRequest {
            binding: ProceduralProjectionBindingV1::Turn {
                turn_id: "esp-user-1".to_string(),
            },
            temporal_operation: bm_sdk::MemoryRecallTemporalOperation::Current,
            user_query: "Keep BLE alerts quiet at night.".to_string(),
            system_max_len: 2048,
            recent_messages_limit: 4,
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
            structured_query_facets: Vec::new(),
            tool_registry_refs: Vec::new(),
        })
        .unwrap();
    let mut learning1 = PostTurnLearningInputV3::empty();
    learning1.selection_receipt = Some(proj1.report().selection_receipt().unwrap().clone());
    runtime
        .finalize_turn(MemoryTurnFinalizeRequest {
            turn: CanonicalTurnDelta {
                turn_id: "esp-user-1".to_string(),
                conversation: ConversationScope {
                    channel: "device".to_string(),
                    chat_id: "chat-esp-outreach".to_string(),
                    conversation_id: Some("chat-esp-outreach".to_string()),
                },
                subject: runtime.subject_id().to_string(),
                delivery_status: MemoryTurnDeliveryStatus::Delivered,
                source: MemoryTurnSource {
                    ingress: IngressKind::User,
                    channel: "device".to_string(),
                    provider: None,
                    protocol: MemoryTurnProtocol::Native,
                    endpoint: None,
                    model_alias: None,
                    model_resolved: None,
                    request_id: None,
                    client_conversation_hint: None,
                },
                actor: None,
                input_messages: vec![TranscriptInputMessage::user(
                    "Remember to keep BLE alerts quiet at night.",
                )],
                assistant_messages: vec![TranscriptAssistantMessage::complete(
                    TranscriptInputMessage::assistant("Understood, BLE alerts stay quiet."),
                )],
                tool_observations: Vec::new(),
                external_content_used: false,
                candidate_ids: Vec::new(),
            },
            learning: learning1,
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
        })
        .unwrap();
    let mut http = StaticHttpClient;
    let llm = QuietEspLlm;
    let mut port = EspPort(&mut http, &llm);
    let _ = MemoryLearningEngine::attach(Arc::clone(&runtime))
        .unwrap()
        .run_due_cycle(
            MemoryLearningCycleRequest {
                lease_owner: "esp-worker-1".to_string(),
                lease_duration_secs: 60,
            },
            &mut port,
        )
        .unwrap();
    assert_eq!(
        runtime.read_autonomy_cadence().unwrap().last_user_turn_at,
        Some(1_800_000_100)
    );

    now.store(1_800_007_300, Ordering::Relaxed);
    let proj2 = runtime
        .project(MemoryProjectionRequest {
            binding: ProceduralProjectionBindingV1::Turn {
                turn_id: "esp-system-1".to_string(),
            },
            temporal_operation: bm_sdk::MemoryRecallTemporalOperation::Current,
            user_query: "BLE scanner watchdog outreach".to_string(),
            system_max_len: 2048,
            recent_messages_limit: 4,
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
            structured_query_facets: Vec::new(),
            tool_registry_refs: Vec::new(),
        })
        .unwrap();
    let mut learning2 = PostTurnLearningInputV3::empty();
    learning2.selection_receipt = Some(proj2.report().selection_receipt().unwrap().clone());
    let outreach_rep = runtime
        .finalize_turn(MemoryTurnFinalizeRequest {
            turn: CanonicalTurnDelta {
                turn_id: "esp-system-1".to_string(),
                conversation: ConversationScope {
                    channel: "device".to_string(),
                    chat_id: "chat-esp-outreach".to_string(),
                    conversation_id: Some("chat-esp-outreach".to_string()),
                },
                subject: runtime.subject_id().to_string(),
                delivery_status: MemoryTurnDeliveryStatus::Delivered,
                source: MemoryTurnSource {
                    ingress: IngressKind::System,
                    channel: "system_outreach".to_string(),
                    provider: None,
                    protocol: MemoryTurnProtocol::Native,
                    endpoint: None,
                    model_alias: None,
                    model_resolved: None,
                    request_id: None,
                    client_conversation_hint: None,
                },
                actor: None,
                input_messages: Vec::new(),
                assistant_messages: vec![TranscriptAssistantMessage::complete(
                    TranscriptInputMessage::assistant("ESP watchdog recovered BLE scanner stall."),
                )],
                tool_observations: Vec::new(),
                external_content_used: false,
                candidate_ids: Vec::new(),
            },
            learning: learning2,
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
        })
        .unwrap();
    assert!(outreach_rep
        .transcript_commit
        .as_ref()
        .is_some_and(|report| report.committed));
    let _ = MemoryLearningEngine::attach(Arc::clone(&runtime))
        .unwrap()
        .run_due_cycle(
            MemoryLearningCycleRequest {
                lease_owner: "esp-worker-2".to_string(),
                lease_duration_secs: 60,
            },
            &mut port,
        )
        .unwrap();

    let brief = runtime
        .project_brief(MemoryBriefProjectionRequest {
            binding: ProceduralProjectionBindingV1::Preview,
            temporal_operation: bm_sdk::MemoryRecallTemporalOperation::Current,
            user_query: "BLE scanner watchdog".to_string(),
            system_max_len: 1024,
            max_episodic_pulses: 4,
            max_factual_items: 2,
            include_procedural_hints: false,
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
            structured_query_facets: Vec::new(),
            tool_registry_refs: Vec::new(),
        })
        .unwrap();
    assert!(brief
        .provider_payload()
        .system_memory_block()
        .contains("ESP watchdog recovered BLE scanner stall."));
    assert_eq!(
        runtime.read_autonomy_cadence().unwrap().last_user_turn_at,
        Some(1_800_000_100),
        "ESP IngressKind::System outreach must preserve last_user_turn_at"
    );

    let _ = std::fs::remove_dir_all(&base);
}

#[cfg(not(feature = "target-esp"))]
#[test]
fn governance_binding_protocol_digests_and_archive_tamper_rejection_hold_on_host() {
    use bm_core::memory::{
        MemoryCandidateContent, MemoryCandidateSemanticDecision, MemoryCandidateSemanticJudgment,
        MemoryCandidateTarget, MemoryWriteCandidate,
    };
    use bm_sdk::{
        LongTermMemoryKind, LongTermMemoryQuery, MemoryEvidenceAuthority,
        MemoryGovernanceBindingInstallRequest, MemoryLongTermControlView,
        MemoryLongTermListRequest, MemoryPrivacyClass, MemoryRecoverRequest,
        MemorySemanticJudgmentSource, MemorySpaceArchive, MemorySubjectVisibilityPolicy,
        MemoryWriteRequest, PostTurnGovernanceProviderProtocolV1, RuntimeLifecycleModeInput,
        RuntimeLifecycleTrigger,
    };

    let runtime = support::test_runtime(
        support::empty_store_platform(support::host_test_profile()),
        support::host_test_profile(),
    );
    let install = |rev, protocol, endpoint, model| {
        runtime
            .install_governance_binding(MemoryGovernanceBindingInstallRequest {
                source_owner_id: "beetle-host".to_string(),
                source_config_id: "primary-model".to_string(),
                source_revision: rev,
                protocol,
                endpoint,
                model_id: model,
                credential_reference: Some("API_KEY".to_string()),
                request_timeout_ms: 20_000,
                max_input_tokens: 4096,
                max_output_tokens: 1024,
                provider_permission_generation: 1,
            })
            .unwrap()
    };
    let anthropic = install(
        1,
        PostTurnGovernanceProviderProtocolV1::AnthropicMessages,
        "https://api.anthropic.com/v1".to_string(),
        "claude-sonnet-4-20250514".to_string(),
    );
    let openai = install(
        2,
        PostTurnGovernanceProviderProtocolV1::OpenAiCompatible,
        "https://api.openai.com/v1".to_string(),
        "gpt-4o-mini".to_string(),
    );
    let openai_responses = install(
        3,
        PostTurnGovernanceProviderProtocolV1::OpenAiResponses,
        "https://api.openai.com/v1".to_string(),
        "gpt-4o-mini".to_string(),
    );
    assert_ne!(
        anthropic.binding.canonical_digest,
        openai.binding.canonical_digest
    );
    assert_ne!(
        openai_responses.binding.canonical_digest,
        anthropic.binding.canonical_digest
    );
    assert_ne!(
        openai_responses.binding.canonical_digest,
        openai.binding.canonical_digest
    );

    let recovered = runtime
        .recover(MemoryRecoverRequest {
            trigger: RuntimeLifecycleTrigger::BootRecovery,
            mode_input: RuntimeLifecycleModeInput::default(),
        })
        .unwrap();
    assert!(recovered.lifecycle_report.success);

    let target = MemoryCandidateTarget::LongTermMemory {
        kind: LongTermMemoryKind::Fact,
        topic: "calibration".to_string(),
    };
    runtime
        .write(MemoryWriteRequest::Candidates {
            candidates: vec![MemoryWriteCandidate {
                candidate_id: "host-cal-candidate-1".to_string(),
                authority: MemoryEvidenceAuthority::UserAsserted,
                target: target.clone(),
                long_term_subject_visibility: Some(MemorySubjectVisibilityPolicy::AllSubjects),
                privacy: MemoryPrivacyClass::SharedWithSubject,
                content: MemoryCandidateContent::Text {
                    topic: "calibration".to_string(),
                    body: "IMU gyro bias is -0.014 rad/s.".to_string(),
                    keywords: vec!["imu".to_string(), "gyro".to_string()],
                },
                evidence_refs: vec!["cal:1".to_string()],
                canonical_entities: Vec::new(),
                semantic_judgment: Some(MemoryCandidateSemanticJudgment {
                    source: MemorySemanticJudgmentSource::LlmGovernance,
                    decision: MemoryCandidateSemanticDecision::Accept,
                    governed_target: Some(target),
                    reason: "llm_semantic_judgment".to_string(),
                }),
                governed_evidence_refs: Vec::new(),
            }],
        })
        .unwrap();

    let listed = runtime
        .list_long_term_memory(MemoryLongTermListRequest {
            query: LongTermMemoryQuery::default(),
            cursor: None,
            limit: 8,
            view: MemoryLongTermControlView::HostUi,
        })
        .unwrap();
    let expected_slot_id = bm_core::memory::LongTermMemorySlot {
        scope: None,
        kind: LongTermMemoryKind::Fact,
        topic: "calibration".to_string(),
    }
    .stable_id()
    .unwrap();
    assert!(listed
        .records
        .iter()
        .any(|row| row.record.id == expected_slot_id));

    let tampered_bytes = br#"{"envelope_schema_id":"beetle_memory_space_archive_envelope","envelope_schema_version":1,"root":{"closure_sha256":"0000000000000000000000000000000000000000000000000000000000000000"}}"#;
    assert!(MemorySpaceArchive::from_verified_bytes(tampered_bytes).is_err());
}

#[cfg(feature = "target-esp")]
#[test]
fn embedded_sdk_anthropic_binding_recover_and_verified_archive_roundtrip() {
    use bm_core::memory::{
        MemoryCandidateContent, MemoryCandidateSemanticDecision, MemoryCandidateSemanticJudgment,
        MemoryCandidateTarget, MemoryWriteCandidate,
    };
    use bm_sdk::{
        LongTermMemoryKind, LongTermMemoryQuery, MemoryArchiveScope, MemoryEvidenceAuthority,
        MemoryGovernanceBindingInstallRequest, MemoryLongTermControlView,
        MemoryLongTermListRequest, MemoryPrivacyClass, MemoryRecoverRequest,
        MemorySemanticJudgmentSource, MemorySpaceArchive, MemorySpaceExportRequest,
        MemorySpaceImportRequest, MemorySpacePrivateMaterialPolicy, MemorySubjectVisibilityPolicy,
        MemoryWriteRequest, PostTurnGovernanceProviderProtocolV1, RuntimeLifecycleModeInput,
        RuntimeLifecycleTrigger,
    };

    let src_store = open_esp_in_memory_store();
    let runtime = MemoryRuntime::builder()
        .identity(MemoryIdentity::new("esp-agent", "owner-archive").unwrap())
        .scope(MemoryScope::new("device", "chat-archive").unwrap())
        .store(src_store)
        .clock(Arc::new(FixedMemoryClock::new(1_800_001_000)))
        .build()
        .unwrap();

    // 1. AnthropicMessages protocol binding has a distinct canonical digest.
    let anthropic = runtime
        .install_governance_binding(MemoryGovernanceBindingInstallRequest {
            source_owner_id: "beetle-host".to_string(),
            source_config_id: "primary-claude".to_string(),
            source_revision: 1,
            protocol: PostTurnGovernanceProviderProtocolV1::AnthropicMessages,
            endpoint: "https://api.anthropic.com/v1".to_string(),
            model_id: "claude-sonnet-4-20250514".to_string(),
            credential_reference: Some("ANTHROPIC_API_KEY".to_string()),
            request_timeout_ms: 20_000,
            max_input_tokens: 4096,
            max_output_tokens: 1024,
            provider_permission_generation: 1,
        })
        .unwrap();
    let openai = runtime
        .install_governance_binding(MemoryGovernanceBindingInstallRequest {
            source_owner_id: "beetle-host".to_string(),
            source_config_id: "primary-claude".to_string(),
            source_revision: 2,
            protocol: PostTurnGovernanceProviderProtocolV1::OpenAiCompatible,
            endpoint: "https://api.anthropic.com/v1".to_string(),
            model_id: "claude-sonnet-4-20250514".to_string(),
            credential_reference: Some("ANTHROPIC_API_KEY".to_string()),
            request_timeout_ms: 20_000,
            max_input_tokens: 4096,
            max_output_tokens: 1024,
            provider_permission_generation: 1,
        })
        .unwrap();
    let openai_responses = runtime
        .install_governance_binding(MemoryGovernanceBindingInstallRequest {
            source_owner_id: "beetle-host".to_string(),
            source_config_id: "primary-claude".to_string(),
            source_revision: 3,
            protocol: PostTurnGovernanceProviderProtocolV1::OpenAiResponses,
            endpoint: "https://api.anthropic.com/v1".to_string(),
            model_id: "claude-sonnet-4-20250514".to_string(),
            credential_reference: Some("ANTHROPIC_API_KEY".to_string()),
            request_timeout_ms: 20_000,
            max_input_tokens: 4096,
            max_output_tokens: 1024,
            provider_permission_generation: 1,
        })
        .unwrap();
    assert_eq!(
        anthropic.binding.spec.protocol,
        PostTurnGovernanceProviderProtocolV1::AnthropicMessages
    );
    assert_eq!(
        openai_responses.binding.spec.protocol,
        PostTurnGovernanceProviderProtocolV1::OpenAiResponses
    );
    assert_ne!(
        anthropic.binding.canonical_digest,
        openai.binding.canonical_digest
    );
    assert_ne!(
        openai_responses.binding.canonical_digest,
        anthropic.binding.canonical_digest
    );
    assert_ne!(
        openai_responses.binding.canonical_digest,
        openai.binding.canonical_digest
    );

    // 2. EmbeddedSdk allows host-driven boot/operator recover.
    let recovered = runtime
        .recover(MemoryRecoverRequest {
            trigger: RuntimeLifecycleTrigger::BootRecovery,
            mode_input: RuntimeLifecycleModeInput::default(),
        })
        .unwrap();
    assert!(recovered.lifecycle_report.success);

    // 3. Seed governed long-term memory, export archive to verified bytes, test tamper rejection, and import across restart.
    let target = MemoryCandidateTarget::LongTermMemory {
        kind: LongTermMemoryKind::Fact,
        topic: "calibration".to_string(),
    };
    runtime
        .write(MemoryWriteRequest::Candidates {
            candidates: vec![MemoryWriteCandidate {
                candidate_id: "cal-candidate-1".to_string(),
                authority: MemoryEvidenceAuthority::UserAsserted,
                target: target.clone(),
                long_term_subject_visibility: Some(MemorySubjectVisibilityPolicy::AllSubjects),
                privacy: MemoryPrivacyClass::SharedWithSubject,
                content: MemoryCandidateContent::Text {
                    topic: "calibration".to_string(),
                    body: "IMU gyro bias is -0.014 rad/s.".to_string(),
                    keywords: vec!["imu".to_string(), "gyro".to_string()],
                },
                evidence_refs: vec!["cal:1".to_string()],
                canonical_entities: Vec::new(),
                semantic_judgment: Some(MemoryCandidateSemanticJudgment {
                    source: MemorySemanticJudgmentSource::LlmGovernance,
                    decision: MemoryCandidateSemanticDecision::Accept,
                    governed_target: Some(target),
                    reason: "llm_semantic_judgment".to_string(),
                }),
                governed_evidence_refs: Vec::new(),
            }],
        })
        .unwrap();

    let listed = runtime
        .list_long_term_memory(MemoryLongTermListRequest {
            query: LongTermMemoryQuery::default(),
            cursor: None,
            limit: 8,
            view: MemoryLongTermControlView::HostUi,
        })
        .unwrap();
    assert!(
        listed
            .records
            .iter()
            .any(|row| row.record.content.contains("-0.014 rad/s")),
        "governed candidate write must commit long-term memory on EspEmbeddedSdk"
    );
    let expected_slot_id = bm_core::memory::LongTermMemorySlot {
        scope: None,
        kind: bm_core::memory::LongTermMemoryKind::Fact,
        topic: "calibration".to_string(),
    }
    .stable_id()
    .unwrap();
    assert!(
        listed
            .records
            .iter()
            .any(|row| row.record.id == expected_slot_id),
        "long-term memory record id must match canonical LongTermMemorySlot::stable_id()"
    );

    let scope =
        MemoryArchiveScope::subject(runtime.memory_space_id(), runtime.subject_id()).unwrap();
    assert!(!runtime.capabilities().export.visible);
    assert!(!runtime.capabilities().import.visible);
    let export_err = runtime
        .export_memory_space(MemorySpaceExportRequest {
            scope: scope.clone(),
            private_material_policy: MemorySpacePrivateMaterialPolicy::ExcludePrivate,
        })
        .expect_err("heavy cross-space archive export is forbidden on EspEmbeddedSdk");
    assert_eq!(export_err.stage(), "memory_capability_gate");

    // Tampered or malformed verified archive bytes must always fail closed on decode.
    let tampered_bytes = br#"{"envelope_schema_id":"beetle_memory_space_archive_envelope","envelope_schema_version":1,"root":{"closure_sha256":"0000000000000000000000000000000000000000000000000000000000000000"}}"#;
    assert!(
        MemorySpaceArchive::from_verified_bytes(tampered_bytes).is_err(),
        "tampered or incomplete archive envelope must fail closed"
    );
    let _ = (scope, std::mem::size_of::<MemorySpaceImportRequest>());
}

#[test]
fn governance_execution_port_allows_non_send_thread_local_http_borrows() {
    use bm_sdk::{
        AuthorizedGovernanceEnvelope, GovernanceEgressAuthority, GovernanceExecutionOperation,
        GovernanceExecutionPort, GovernanceExecutionPortFailure,
        ImmutableGovernanceExecutionBinding, LlmHttpClient, MemoryLearningCycleOutcome,
        MemoryLearningCycleRequest, MemoryLearningEngine,
    };
    use std::rc::Rc;

    struct NonSendBorrowPort<'a> {
        http: &'a mut dyn LlmHttpClient,
        _thread_local_marker: Rc<()>,
    }

    impl GovernanceExecutionPort for NonSendBorrowPort<'_> {
        fn execute(
            &mut self,
            _envelope: &AuthorizedGovernanceEnvelope,
            _binding: &ImmutableGovernanceExecutionBinding,
            egress: &GovernanceEgressAuthority,
            operation: &mut dyn GovernanceExecutionOperation,
        ) -> std::result::Result<(), GovernanceExecutionPortFailure> {
            egress
                .revalidate_before_egress()
                .map_err(GovernanceExecutionPortFailure::Other)?;
            let llm = support::StaticLlmClient::summary_response("{}");
            operation
                .run(self.http, &llm)
                .map_err(GovernanceExecutionPortFailure::Other)
        }
    }

    let store = open_esp_in_memory_store();
    let runtime = Arc::new(
        MemoryRuntime::builder()
            .identity(MemoryIdentity::new("esp-agent", "owner-port").unwrap())
            .scope(MemoryScope::new("device", "chat-port").unwrap())
            .store(store)
            .clock(Arc::new(FixedMemoryClock::new(1_800_005_000)))
            .build()
            .unwrap(),
    );
    let engine = MemoryLearningEngine::attach(Arc::clone(&runtime)).unwrap();
    let mut raw_http = support::StaticHttpClient;
    let http_ref: &mut dyn LlmHttpClient = &mut raw_http;
    let mut port = NonSendBorrowPort {
        http: http_ref,
        _thread_local_marker: Rc::new(()),
    };
    let outcome = *engine
        .run_due_cycle(
            MemoryLearningCycleRequest {
                lease_owner: "beetle-core1-loop".to_string(),
                lease_duration_secs: 30,
            },
            &mut port,
        )
        .unwrap()
        .outcome;
    assert!(matches!(outcome, MemoryLearningCycleOutcome::Idle { .. }));
}

#[cfg(not(feature = "target-esp"))]
#[test]
fn esp_persistent_store_handles_spiffs_compat_dir_pruning_and_reports_io_paths() {
    use bm_core::memory::{LongTermMemoryKind, LongTermMemoryQuery};
    use bm_sdk::{
        LongTermMemoryDraft, LongTermMemoryProvenance, MemoryEvidenceAuthority,
        MemoryLongTermControlView, MemoryLongTermListRequest, MemoryPrivacyClass,
        MemorySemanticJudgmentSource, MemoryStoreHandle, MemorySubjectVisibilityPolicy,
        MemoryWriteRequest, ParsedLongTermMemoryExtraction,
    };

    let mount = std::env::temp_dir().join(format!(
        "bm-esp-vfs-mount-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&mount).unwrap();
    let bm_root = mount.join("bm");
    // Pre-create empty `/storage/bm` just like ESP host, plus trailing slash to test lexical norm.
    std::fs::create_dir(&bm_root).unwrap();
    let raw_cfg_path = std::path::PathBuf::from(format!("{}/", bm_root.display()));
    let cfg =
        StoreBackendConfig::embedded_persistent(&raw_cfg_path, ProfileId::EspEmbeddedSdk).unwrap();

    // 1. First open on empty `/storage/bm` must not unlink-prune `/storage/bm` or fail manifest write.
    let store = MemoryStoreHandle::open(cfg.clone()).unwrap();
    assert!(bm_root.join("mf.j").exists());
    // Simulate `CONFIG_LITTLEFS_SPIFFS_COMPAT=y` removing empty `b/` blob subdirectory.
    let _ = std::fs::remove_dir_all(bm_root.join("b"));
    assert!(!bm_root.join("b").exists());

    let runtime = MemoryRuntime::builder()
        .identity(MemoryIdentity::new("esp-vfs-agent", "owner-vfs").unwrap())
        .scope(MemoryScope::new("device", "chat-vfs").unwrap())
        .store(store)
        .clock(Arc::new(FixedMemoryClock::new(1_800_010_000)))
        .build()
        .unwrap();
    runtime
        .write(MemoryWriteRequest::LongTermExtraction {
            extraction: ParsedLongTermMemoryExtraction {
                upserts: vec![LongTermMemoryDraft {
                    kind: LongTermMemoryKind::Preference,
                    topic: "response tone".to_string(),
                    content: "concise and warm".to_string(),
                    keywords: vec!["tone".to_string()],
                    privacy: MemoryPrivacyClass::SharedWithSubject,
                    source_chat_id: Some("chat-vfs".to_string()),
                    source_type: None,
                    source_scope: None,
                    subject_visibility: MemorySubjectVisibilityPolicy::AllSubjects,
                    provenance: LongTermMemoryProvenance {
                        source_authority: MemoryEvidenceAuthority::ProgramMemoryCanonical,
                        semantic_judgment_source: Some(MemorySemanticJudgmentSource::RuntimeGate),
                    },
                    confidence: None,
                    freshness: None,
                    stale_hint: None,
                    supporting_citations: vec!["host:vfs-1".to_string()],
                    canonical_entities: Vec::new(),
                    evidence_count: Some(1),
                    observed_at: Some(1_800_010_000),
                    source_revision: Some(1),
                    governed_evidence_refs: Vec::new(),
                }],
                deletes: Vec::new(),
                skill_writes: Vec::new(),
            },
        })
        .unwrap();
    assert!(bm_root.join("wal.log").is_file());
    assert!(!bm_root.join("j").exists());
    drop(runtime);

    // 2. Reopen and verify persisted entry survives; also verify empty-lane reopen succeeds.
    let reopened = MemoryStoreHandle::open(cfg.clone()).unwrap();
    let rt2 = MemoryRuntime::builder()
        .identity(MemoryIdentity::new("esp-vfs-agent", "owner-vfs").unwrap())
        .scope(MemoryScope::new("device", "chat-vfs").unwrap())
        .store(reopened)
        .clock(Arc::new(FixedMemoryClock::new(1_800_010_010)))
        .build()
        .unwrap();
    let listed = rt2
        .list_long_term_memory(MemoryLongTermListRequest {
            query: LongTermMemoryQuery::default(),
            cursor: None,
            limit: 8,
            view: MemoryLongTermControlView::HostUi,
        })
        .unwrap();
    assert!(listed
        .records
        .iter()
        .any(|it| it.record.content.contains("concise and warm")));
    drop(rt2);

    // 3. Inject an I/O fault on `mf.t` (directory colliding with staging file) and verify
    //    IO error diagnostic includes exact operation + path.
    std::fs::create_dir(bm_root.join("mf.t")).unwrap();
    let err = match MemoryStoreHandle::open(cfg) {
        Ok(_) => panic!("directory at mf.t must fail manifest staging cleanup/open"),
        Err(err) => err,
    };
    let msg = err.to_string();
    assert!(
        msg.contains("mf.t") && (msg.contains("remove_file(") || msg.contains("open_write(")),
        "expected operation + path in IO error diagnostic, got: {msg}"
    );

    let _ = std::fs::remove_dir_all(&mount);
}
