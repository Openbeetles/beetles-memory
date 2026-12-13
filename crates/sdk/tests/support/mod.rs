#![allow(dead_code)]

pub mod procedural;

use std::sync::Arc;

use bm_core::llm::{
    LlmClient, LlmHttpClient, LlmModelCompat, LlmResponse, Message, StopReason, ToolChoicePolicy,
    ToolSpec,
};
use bm_core::memory::LongTermMemoryKind;
use bm_core::platform::ResponseBody;
use bm_sdk::{
    default_agent_subject_id, default_memory_space_id, LongTermMemoryDraft,
    LongTermMemoryProvenance, MemoryCapabilityPolicy, MemoryClock, MemoryEvidenceAuthority,
    MemoryIdentity, MemoryPrivacyClass, MemoryPrivacyPolicy, MemoryRuntime, MemoryScope,
    MemorySemanticJudgmentSource, MemoryStoreHandle, MemorySubjectVisibilityPolicy,
    MemoryWriteRequest, NoopMemoryAuditSink, ParsedLongTermMemoryExtraction, ProfileId, Result,
    RuntimeSkillOwningScope, StoreBackendConfig, SubjectDescriptor, SubjectRegistry,
    SubjectScopedRuntime,
};
#[cfg(feature = "nonproduction-replay-harness")]
use bm_sdk::{
    GovernedRuntimeSkillWriteInput, NonproductionRuntimeBudgetLimits, RuntimeSkillCreationRef,
    RuntimeSkillWrite,
};

struct FixedMemoryClock {
    now_secs: u64,
}

pub fn fixed_clock(now_secs: u64) -> Arc<dyn MemoryClock> {
    Arc::new(FixedMemoryClock::new(now_secs))
}

pub fn host_embedded_profile() -> ProfileId {
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    compile_error!("SDK host contract tests require macOS, Windows, or Linux");
    #[cfg(target_os = "macos")]
    {
        ProfileId::DesktopMacosEmbeddedSdk
    }
    #[cfg(target_os = "linux")]
    {
        ProfileId::DesktopLinuxEmbeddedSdk
    }
    #[cfg(target_os = "windows")]
    {
        ProfileId::DesktopWindowsEmbeddedSdk
    }
}

pub fn host_test_profile() -> ProfileId {
    #[cfg(feature = "nonproduction-replay-harness")]
    {
        ProfileId::native_dev_full().expect("native dev-full profile")
    }
    #[cfg(not(feature = "nonproduction-replay-harness"))]
    {
        host_embedded_profile()
    }
}

pub fn runtime_skill_subject_scope() -> RuntimeSkillOwningScope {
    RuntimeSkillOwningScope::Subject {
        mounted_subject_id: default_agent_subject_id("agent-main"),
    }
}

#[cfg(feature = "nonproduction-replay-harness")]
pub fn governed_runtime_skill_write(write: RuntimeSkillWrite) -> GovernedRuntimeSkillWriteInput {
    GovernedRuntimeSkillWriteInput {
        write,
        creation_ref: RuntimeSkillCreationRef::ReplayPromotion {
            candidate_ref: "test:governed-runtime-skill".to_string(),
            verification_receipt_digest:
                "sha256:0000000000000000000000000000000000000000000000000000000000000000"
                    .to_string(),
        },
        privacy_class: MemoryPrivacyClass::SharedWithSubject,
    }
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
            internal_heap_free_bytes: Some(2 * 1024 * 1024),
            internal_heap_minimum_free_bytes: Some(1536 * 1024),
            internal_heap_largest_block_bytes: Some(1024 * 1024),
            psram_total_bytes: Some(16 * 1024 * 1024),
            psram_free_bytes: Some(12 * 1024 * 1024),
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

pub fn empty_store_platform(profile: ProfileId) -> MemoryStoreHandle {
    let config = StoreBackendConfig::in_memory(profile).expect("store config");
    open_memory_store(config).expect("store platform")
}

pub fn open_memory_store(config: StoreBackendConfig) -> Result<MemoryStoreHandle> {
    if config.profile().target() == bm_sdk::TargetFeature::Esp {
        return MemoryStoreHandle::open_with_firmware_resource_probe(
            config,
            Arc::new(TestEspFirmwareProbe),
        );
    }
    #[cfg(feature = "nonproduction-replay-harness")]
    return MemoryStoreHandle::open_for_nonproduction_harness(config);
    #[cfg(not(feature = "nonproduction-replay-harness"))]
    MemoryStoreHandle::open(config)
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

pub fn open_esp_embedded_store(
    profile: ProfileId,
    flash_root: &std::path::Path,
) -> MemoryStoreHandle {
    let config = StoreBackendConfig::embedded_persistent(flash_root, profile)
        .expect("esp embedded store config")
        .with_embedded_storage_io(Arc::new(TestBoundedVfsStorageIo::new(
            flash_root,
            7 * 1024 * 1024,
        )));
    open_memory_store(config).expect("esp embedded store")
}

#[cfg(feature = "nonproduction-replay-harness")]
pub fn empty_store_platform_with_budget(
    profile: ProfileId,
    limits: NonproductionRuntimeBudgetLimits,
) -> MemoryStoreHandle {
    let config = StoreBackendConfig::in_memory(profile)
        .expect("store config")
        .with_nonproduction_runtime_budget_limits(limits);
    open_memory_store(config).expect("store platform")
}

pub fn seeded_store_platform(profile: ProfileId) -> MemoryStoreHandle {
    let platform = empty_store_platform(profile);
    seed_long_term_memory(&platform, profile);
    platform
}

pub fn seed_long_term_memory(platform: &MemoryStoreHandle, profile: ProfileId) {
    let runtime = test_runtime(platform.clone(), profile);
    runtime
        .write(MemoryWriteRequest::LongTermExtraction {
            extraction: ParsedLongTermMemoryExtraction {
                upserts: vec![LongTermMemoryDraft {
                    kind: LongTermMemoryKind::Project,
                    topic: "release safety".to_string(),
                    content: "Verify release artifacts before publishing.".to_string(),
                    keywords: vec!["release".to_string(), "artifact".to_string()],
                    privacy: MemoryPrivacyClass::SharedWithSubject,
                    source_chat_id: Some("chat-1".to_string()),
                    source_type: None,
                    source_scope: Some(bm_sdk::LongTermMemorySourceScope::User),
                    subject_visibility: MemorySubjectVisibilityPolicy::AllSubjects,
                    provenance: LongTermMemoryProvenance {
                        source_authority: MemoryEvidenceAuthority::ProgramMemoryCanonical,
                        semantic_judgment_source: Some(MemorySemanticJudgmentSource::RuntimeGate),
                    },
                    confidence: None,
                    freshness: None,
                    stale_hint: None,
                    supporting_citations: vec!["seeded sdk test".to_string()],
                    canonical_entities: Vec::new(),
                    evidence_count: Some(1),
                    observed_at: Some(1_800_000_000),
                    source_revision: Some(1),
                    governed_evidence_refs: Vec::new(),
                }],
                deletes: Vec::new(),
                skill_writes: Vec::new(),
            },
        })
        .expect("seed long-term memory");
}

/// The harness may seed raw state only after the synthetic host has
/// established the authority for this space, independently of the data.
pub fn initialize_test_space(store: &MemoryStoreHandle, owner: &str, extra: &[&str]) {
    let mut registry = bm_sdk::SubjectRegistry::single_agent_default(owner, "agent-main").unwrap();
    for id in extra {
        registry
            .upsert_subject(bm_sdk::SubjectDescriptor::agent_persona(
                *id,
                "Additional subject",
            ))
            .unwrap();
    }
    store.initialize_subject_registry(registry).unwrap();
}

pub fn test_runtime_with_scope(
    platform: MemoryStoreHandle,
    profile: ProfileId,
    channel: &str,
    chat_id: &str,
) -> MemoryRuntime {
    test_runtime_with_identity_scope(
        platform,
        profile,
        "agent-main",
        "owner-default",
        channel,
        chat_id,
    )
}

pub fn test_runtime_with_identity_scope(
    platform: MemoryStoreHandle,
    _profile: ProfileId,
    agent_id: &str,
    owner_id: &str,
    channel: &str,
    chat_id: &str,
) -> MemoryRuntime {
    MemoryRuntime::builder()
        .identity(MemoryIdentity::new(agent_id, owner_id).expect("identity"))
        .scope(MemoryScope::new(channel, chat_id).expect("scope"))
        .store(platform)
        .clock(Arc::new(FixedMemoryClock::new(1_800_000_000)))
        .capability_policy(MemoryCapabilityPolicy::strict_profile())
        .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
        .audit_sink(Arc::new(NoopMemoryAuditSink))
        .build()
        .expect("runtime")
}

pub fn test_runtime_with_scope_and_subject(
    platform: MemoryStoreHandle,
    profile: ProfileId,
    channel: &str,
    chat_id: &str,
    subject_id: &str,
) -> MemoryRuntime {
    test_runtime_with_identity_scope_and_subject(
        platform,
        profile,
        "agent-main",
        "owner-default",
        subject_id,
        channel,
        chat_id,
    )
}

pub fn test_runtime_with_scope_subject_and_privacy(
    platform: MemoryStoreHandle,
    _profile: ProfileId,
    channel: &str,
    chat_id: &str,
    subject_id: &str,
    privacy_policy: MemoryPrivacyPolicy,
) -> MemoryRuntime {
    MemoryRuntime::builder()
        .identity(MemoryIdentity::new("agent-main", "owner-default").expect("identity"))
        .subject_id(subject_id)
        .scope(MemoryScope::new(channel, chat_id).expect("scope"))
        .store(platform)
        .clock(Arc::new(FixedMemoryClock::new(1_800_000_000)))
        .capability_policy(MemoryCapabilityPolicy::strict_profile())
        .privacy_policy(privacy_policy)
        .audit_sink(Arc::new(NoopMemoryAuditSink))
        .build()
        .expect("runtime")
}

pub fn test_runtime_with_identity_scope_and_subject(
    platform: MemoryStoreHandle,
    _profile: ProfileId,
    agent_id: &str,
    owner_id: &str,
    subject_id: &str,
    channel: &str,
    chat_id: &str,
) -> MemoryRuntime {
    MemoryRuntime::builder()
        .identity(MemoryIdentity::new(agent_id, owner_id).expect("identity"))
        .subject_id(subject_id)
        .scope(MemoryScope::new(channel, chat_id).expect("scope"))
        .store(platform)
        .clock(Arc::new(FixedMemoryClock::new(1_800_000_000)))
        .capability_policy(MemoryCapabilityPolicy::strict_profile())
        .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
        .audit_sink(Arc::new(NoopMemoryAuditSink))
        .build()
        .expect("runtime")
}

pub fn test_runtime_with_delegated_actor(
    platform: MemoryStoreHandle,
    _profile: ProfileId,
    mounted_agent_id: &str,
    actor_subject_id: &str,
    chat_id: &str,
) -> MemoryRuntime {
    let owner_id = "owner-default";
    let mounted_subject_id = default_agent_subject_id(mounted_agent_id);
    let mut registry =
        SubjectRegistry::single_agent_default(owner_id, mounted_agent_id).expect("registry");
    if registry.subject(actor_subject_id).is_none() {
        registry
            .upsert_subject(SubjectDescriptor::agent_persona(
                actor_subject_id,
                "Delegated Actor",
            ))
            .expect("delegated actor subject");
    }
    MemoryRuntime::builder()
        .identity(MemoryIdentity::new(mounted_agent_id, owner_id).expect("identity"))
        .scope(MemoryScope::new("llm.gateway", chat_id).expect("scope"))
        .store(platform)
        .subject_registry(registry)
        .scoped_runtime(SubjectScopedRuntime {
            memory_space_id: default_memory_space_id(owner_id),
            mounted_subject_id,
            actor_subject_id: actor_subject_id.to_string(),
            agent_id: mounted_agent_id.to_string(),
            relationship_scope: None,
            projection_policy: "subject_aware_default".to_string(),
            write_policy: "subject_candidate_then_space_governance".to_string(),
        })
        .clock(Arc::new(FixedMemoryClock::new(1_800_000_000)))
        .capability_policy(MemoryCapabilityPolicy::strict_profile())
        .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
        .audit_sink(Arc::new(NoopMemoryAuditSink))
        .build()
        .expect("delegated runtime")
}

pub fn test_runtime_with_subject_registry(
    platform: MemoryStoreHandle,
    mounted_agent_id: &str,
    actor_subject_id: &str,
    chat_id: &str,
    subject_registry: SubjectRegistry,
) -> MemoryRuntime {
    let owner_id = "owner-default";
    let mounted_subject_id = default_agent_subject_id(mounted_agent_id);
    MemoryRuntime::builder()
        .identity(MemoryIdentity::new(mounted_agent_id, owner_id).expect("identity"))
        .scope(MemoryScope::new("llm.gateway", chat_id).expect("scope"))
        .store(platform)
        .subject_registry(subject_registry)
        .scoped_runtime(SubjectScopedRuntime {
            memory_space_id: default_memory_space_id(owner_id),
            mounted_subject_id,
            actor_subject_id: actor_subject_id.to_string(),
            agent_id: mounted_agent_id.to_string(),
            relationship_scope: None,
            projection_policy: "subject_aware_default".to_string(),
            write_policy: "subject_candidate_then_space_governance".to_string(),
        })
        .clock(Arc::new(FixedMemoryClock::new(1_800_000_000)))
        .capability_policy(MemoryCapabilityPolicy::strict_profile())
        .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
        .audit_sink(Arc::new(NoopMemoryAuditSink))
        .build()
        .expect("multi-subject runtime")
}

pub fn test_runtime_with_chat(
    platform: MemoryStoreHandle,
    profile: ProfileId,
    chat_id: &str,
) -> MemoryRuntime {
    test_runtime_with_scope(platform, profile, "local", chat_id)
}

pub fn test_runtime(platform: MemoryStoreHandle, profile: ProfileId) -> MemoryRuntime {
    test_runtime_with_chat(platform, profile, "chat-1")
}

#[derive(Default)]
pub struct StaticHttpClient;

impl LlmHttpClient for StaticHttpClient {
    fn do_post(
        &mut self,
        _url: &str,
        _headers: &[(&str, &str)],
        _body: &[u8],
    ) -> Result<(u16, ResponseBody)> {
        Ok((200, ResponseBody::Heap(Vec::new())))
    }
}

pub struct StaticLlmClient {
    content: String,
}

impl StaticLlmClient {
    pub fn summary_response(content: &str) -> Self {
        Self {
            content: content.to_string(),
        }
    }
}

impl LlmClient for StaticLlmClient {
    fn model_compat(&self) -> LlmModelCompat {
        LlmModelCompat::default()
    }

    fn chat(
        &self,
        _http: &mut dyn LlmHttpClient,
        _system: &str,
        _messages: &[Message],
        _tools: Option<&[ToolSpec]>,
        _tool_choice: ToolChoicePolicy,
    ) -> Result<LlmResponse> {
        Ok(LlmResponse {
            content: self.content.clone(),
            stop_reason: StopReason::EndTurn,
            tool_calls: None,
        })
    }
}
