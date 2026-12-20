#![cfg(all(feature = "sqlite-store", feature = "nonproduction-replay-harness"))]

use bm_core::feature_gate::ProfileId;
use bm_core::memory::{
    system_governor_subject_id, CreateConversationIntent, IngressKind, ProceduralProducerClaimsV1,
    ProceduralProducerPrincipalV1, ProceduralProducerScopeV1, ProceduralProducerSourceAuthorityV1,
    ProceduralProducerSpecV1, ProceduralProducerStateV1, ProceduralProducerToolV1,
    ProceduralSourceSensitivity, SubjectScopedRuntime, TranscriptCatalogLifecycle,
};
use bm_core::skills::{AgentToolDescriptor, AgentToolRegistrySnapshot};
use bm_sdk::{
    AppendTurnItemsIntent, AssistantMessageSettlement, BeginTurnIntent, ConversationKey,
    FinishTurnIntent, MemoryCapabilityPolicy, MemoryClock, MemoryConversationListRequest,
    MemoryIdentity, MemoryPrivacyPolicy, MemoryProceduralProducerControlRequest, MemoryRuntime,
    MemoryScope, MemoryStoreHandle, MemoryTurnProtocol, MemoryTurnSource, NoopMemoryAuditSink,
    ProceduralLearningErrorKeyV1, ProceduralLearningSdkError, StaleOpenTurnPolicy,
    StoreBackendConfig, TranscriptItemInput, TranscriptReplayView, TurnTerminalStatus,
};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const OWNER: &str = "v33-ext-owner";
const AGENT: &str = "v33-ext-agent";
const SPACE: &str = "space:v33-ext-owner";
const CHANNEL: &str = "sdk.direct";
const CHAT: &str = "chat-ext";

struct FixedClock(u64);
impl MemoryClock for FixedClock {
    fn now_secs(&self) -> u64 {
        self.0
    }
}

fn native_profile() -> ProfileId {
    #[cfg(target_os = "macos")]
    {
        ProfileId::DesktopMacosEmbeddedSdk
    }
    #[cfg(target_os = "windows")]
    {
        ProfileId::DesktopWindowsEmbeddedSdk
    }
    #[cfg(target_os = "linux")]
    {
        ProfileId::DesktopLinuxEmbeddedSdk
    }
}

fn temp_dir(tag: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("bm-v33-ext-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    root
}

fn tool_registry() -> AgentToolRegistrySnapshot {
    AgentToolRegistrySnapshot::compact(
        "v33-ext-tools",
        "host",
        vec![AgentToolDescriptor::compact(
            "extract", "Extract", "schema-a",
        )],
        1_800_000_000,
    )
}

fn build_scoped_runtime(
    handle: MemoryStoreHandle,
    as_governor: bool,
    clock_secs: u64,
) -> MemoryRuntime {
    let mut scoped = SubjectScopedRuntime::single_agent_default(OWNER, AGENT, None).unwrap();
    if as_governor {
        scoped.actor_subject_id = system_governor_subject_id(OWNER);
    }
    MemoryRuntime::builder()
        .identity(MemoryIdentity::new(AGENT, OWNER).unwrap())
        .scope(MemoryScope::new(CHANNEL, CHAT).unwrap())
        .scoped_runtime(scoped)
        .store(handle)
        .clock(Arc::new(FixedClock(clock_secs)))
        .capability_policy(MemoryCapabilityPolicy::strict_profile())
        .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
        .audit_sink(Arc::new(NoopMemoryAuditSink))
        .agent_tool_registry(tool_registry())
        .build()
        .unwrap()
}

fn open_sqlite_handle(path: &Path) -> MemoryStoreHandle {
    let cfg = StoreBackendConfig::sqlite(path, native_profile()).unwrap();
    MemoryStoreHandle::open(cfg).unwrap()
}

fn procedural_error_key(err: &bm_core::Error) -> Option<ProceduralLearningErrorKeyV1> {
    match err {
        bm_core::Error::Other { source, .. } => source
            .downcast_ref::<ProceduralLearningSdkError>()
            .map(|e| e.key),
        _ => None,
    }
}

#[test]
fn physical_store_id_is_immutable_distinct_per_sqlite_file_and_none_on_in_memory() {
    let root = temp_dir("physical-store-id");
    let db_a = root.join("disk-a.sqlite3");
    let db_b = root.join("disk-b.sqlite3");

    let handle_a1 = open_sqlite_handle(&db_a);
    let id_a1 = handle_a1
        .physical_store_id()
        .expect("sqlite store must expose physical_store_id");
    let hex_a1 = handle_a1
        .physical_store_id_hex()
        .expect("sqlite store must expose physical_store_id_hex");
    assert_ne!(id_a1, [0u8; 16]);
    assert_eq!(hex_a1.len(), 32);
    assert!(hex_a1.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')));
    assert_eq!(
        handle_a1.open_report().sqlite.unwrap().physical_store_id,
        id_a1
    );
    assert_eq!(handle_a1.open_report().physical_store_id(), Some(id_a1));
    assert_eq!(
        handle_a1.open_report().physical_store_id_hex(),
        Some(hex_a1.clone())
    );
    drop(handle_a1);

    // Reopening the same physical SQLite file preserves the exact immutable store_id.
    let handle_a2 = open_sqlite_handle(&db_a);
    assert_eq!(handle_a2.physical_store_id(), Some(id_a1));
    assert_eq!(handle_a2.physical_store_id_hex(), Some(hex_a1.clone()));

    // A second SQLite file opened with identical identity/profile has a distinct store_id.
    let handle_b = open_sqlite_handle(&db_b);
    let id_b = handle_b.physical_store_id().unwrap();
    let hex_b = handle_b.physical_store_id_hex().unwrap();
    assert_ne!(id_b, [0u8; 16]);
    assert_ne!(id_b, id_a1);
    assert_ne!(hex_b, hex_a1);

    // In-memory store never fabricates a physical_store_id.
    let mem_handle =
        MemoryStoreHandle::open(StoreBackendConfig::in_memory(native_profile()).unwrap()).unwrap();
    assert_eq!(mem_handle.physical_store_id(), None);
    assert_eq!(mem_handle.physical_store_id_hex(), None);
    assert_eq!(mem_handle.open_report().physical_store_id(), None);
    assert_eq!(mem_handle.open_report().physical_store_id_hex(), None);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn read_procedural_producer_tracks_lifecycle_snapshot_rollback_and_governor_gate() {
    let root = temp_dir("read-producer");
    let db_main = root.join("main.sqlite3");
    let db_rollback = root.join("rollback.sqlite3");

    let handle = open_sqlite_handle(&db_main);
    let governor = build_scoped_runtime(handle.clone(), true, 1_800_000_000);
    handle
        .initialize_subject_registry(governor.subject_registry().clone())
        .unwrap();
    let non_governor = build_scoped_runtime(handle.clone(), false, 1_800_000_000);

    // Absent producer returns Ok(None) for SystemGovernor.
    assert_eq!(
        governor.read_procedural_producer("witness-a").unwrap(),
        None
    );

    // Non-governor actor is denied fail-closed even before any producer exists.
    let denied_before = non_governor
        .read_procedural_producer("witness-a")
        .unwrap_err();
    assert_eq!(
        procedural_error_key(&denied_before),
        Some(ProceduralLearningErrorKeyV1::ProducerAuthorityDenied)
    );

    // Empty / invalid binding_id fails closed with ScopeMismatch.
    let invalid_id = governor.read_procedural_producer("").unwrap_err();
    assert_eq!(
        procedural_error_key(&invalid_id),
        Some(ProceduralLearningErrorKeyV1::ScopeMismatch)
    );

    let scope = ProceduralProducerScopeV1 {
        memory_space_id: governor.memory_space_id().to_string(),
        mounted_subject_id: governor.subject_id().to_string(),
        channel_id: CHANNEL.to_string(),
        chat_id: CHAT.to_string(),
    };
    let spec = ProceduralProducerSpecV1 {
        binding_id: "witness-a".into(),
        scope,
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
            registry_ref: tool_registry().registry_ref(),
            tool_id: "extract".into(),
            schema_fingerprint: "schema-a".into(),
        }],
        method_evaluators: Vec::new(),
        source_config_ref: "host-executor-a".into(),
    };

    // Register Active revision 1.
    let registered = governor
        .control_procedural_producer(MemoryProceduralProducerControlRequest {
            operation_id: "op-register-rev1".into(),
            expected_revision: None,
            state: ProceduralProducerStateV1::Active,
            spec: spec.clone(),
        })
        .unwrap();

    let read_rev1 = governor
        .read_procedural_producer("witness-a")
        .unwrap()
        .expect("registered producer must be readable");
    assert_eq!(read_rev1.binding, registered.binding);
    assert_eq!(read_rev1.binding.revision, 1);
    assert_eq!(read_rev1.binding.state, ProceduralProducerStateV1::Active);
    assert_eq!(read_rev1.binding.spec, spec);
    assert_eq!(
        read_rev1.head.current,
        read_rev1.binding.revision_ref().unwrap()
    );

    // Non-governor remains denied after producer registration.
    let denied_after = non_governor
        .read_procedural_producer("witness-a")
        .unwrap_err();
    assert_eq!(
        procedural_error_key(&denied_after),
        Some(ProceduralLearningErrorKeyV1::ProducerAuthorityDenied)
    );

    // Export snapshot at revision 1 before revoking.
    let rev1_snapshot = handle.export_replay_snapshot().unwrap();

    // Revoke to revision 2 using ONLY the read_procedural_producer report (no sidecar file).
    governor
        .control_procedural_producer(MemoryProceduralProducerControlRequest {
            operation_id: "op-revoke-rev2".into(),
            expected_revision: Some(read_rev1.head.current.clone()),
            state: ProceduralProducerStateV1::Revoked,
            spec: read_rev1.binding.spec.clone(),
        })
        .unwrap();

    let read_rev2 = governor
        .read_procedural_producer("witness-a")
        .unwrap()
        .expect("revoked producer head must remain readable");
    assert_eq!(read_rev2.binding.revision, 2);
    assert_eq!(read_rev2.binding.state, ProceduralProducerStateV1::Revoked);
    assert_eq!(
        read_rev2.head.current,
        read_rev2.binding.revision_ref().unwrap()
    );

    // Simulate snapshot rollback into a fresh SQLite DB: read_procedural_producer immediately
    // reflects revision 1 Active without any out-of-band sidecar mismatch.
    let rollback_handle = open_sqlite_handle(&db_rollback);
    rollback_handle
        .initialize_subject_registry(governor.subject_registry().clone())
        .unwrap();
    rollback_handle
        .import_replay_snapshot(&rev1_snapshot)
        .unwrap();
    let rollback_governor = build_scoped_runtime(rollback_handle, true, 1_800_000_000);
    let read_rolled_back = rollback_governor
        .read_procedural_producer("witness-a")
        .unwrap()
        .expect("rolled-back store must report rev1");
    assert_eq!(read_rolled_back.binding.revision, 1);
    assert_eq!(
        read_rolled_back.binding.state,
        ProceduralProducerStateV1::Active
    );
    assert_eq!(read_rolled_back.head.current, read_rev1.head.current);

    let _ = std::fs::remove_dir_all(&root);
}

fn turn_source() -> MemoryTurnSource {
    MemoryTurnSource {
        ingress: IngressKind::User,
        channel: CHANNEL.to_string(),
        provider: Some("native".to_string()),
        protocol: MemoryTurnProtocol::Native,
        endpoint: None,
        model_alias: None,
        model_resolved: None,
        request_id: Some("req-v33-ext".to_string()),
        client_conversation_hint: None,
    }
}

fn conv_key(name: &str) -> ConversationKey {
    ConversationKey::new(SPACE, CHANNEL, name).unwrap()
}

#[test]
fn list_conversations_projects_title_and_active_turn_id_only_for_host_ui_and_owner_views() {
    let root = temp_dir("catalog-meta-projection");
    let db = root.join("catalog.sqlite3");
    let handle = open_sqlite_handle(&db);
    let runtime = build_scoped_runtime(handle, false, 20_000);

    let active_key = conv_key("conv-active");
    let blank_key = conv_key("conv-blank");

    // 1. Create active conversation with title, settle turn 1, then open turn 2.
    runtime
        .create_conversation(CreateConversationIntent {
            key: active_key.clone(),
            title: Some("架构联调会话".to_string()),
            external_thread_id: None,
            now_secs: 20_001,
        })
        .unwrap();
    runtime
        .begin_turn(BeginTurnIntent {
            key: active_key.clone(),
            turn_id: "turn-settled-1".to_string(),
            parent_turn_id: None,
            supersedes_turn_id: None,
            stale_open_turn_policy: StaleOpenTurnPolicy::Reject,
            source: turn_source(),
            actor: None,
            mounted_relationship_id: None,
            host_refs: Vec::new(),
            initial_items: vec![TranscriptItemInput::UserMessage {
                text: "第一轮需求确认".to_string(),
                attachments: Vec::new(),
                steering: false,
                external_content: false,
                observed_at: 20_002,
                reply_to_item_id: None,
                actor: None,
            }],
            now_secs: 20_002,
        })
        .unwrap();
    runtime
        .append_turn_items(AppendTurnItemsIntent {
            key: active_key.clone(),
            turn_id: "turn-settled-1".to_string(),
            append_op_id: "op-settled-1".to_string(),
            items: vec![TranscriptItemInput::AssistantMessage {
                text: "第一轮已确认".to_string(),
                attachments: Vec::new(),
                settlement: AssistantMessageSettlement::Complete,
                observed_at: 20_003,
                reply_to_item_id: None,
                actor: None,
                external_content: false,
            }],
            perception_source_uses: Vec::new(),
            external_content_manifest: None,
            now_secs: 20_003,
        })
        .unwrap();
    runtime
        .finish_turn(
            FinishTurnIntent {
                key: active_key.clone(),
                turn_id: "turn-settled-1".to_string(),
                terminal_status: TurnTerminalStatus::Completed,
                execution_observation: None,
                learning_input: None,
                selection_receipt_id: None,
                now_secs: 20_003,
            },
            None,
        )
        .unwrap();
    runtime
        .begin_turn(BeginTurnIntent {
            key: active_key.clone(),
            turn_id: "turn-open-2".to_string(),
            parent_turn_id: Some("turn-settled-1".to_string()),
            supersedes_turn_id: None,
            stale_open_turn_policy: StaleOpenTurnPolicy::Reject,
            source: turn_source(),
            actor: None,
            mounted_relationship_id: None,
            host_refs: Vec::new(),
            initial_items: vec![TranscriptItemInput::UserMessage {
                text: "第二轮进行中".to_string(),
                attachments: Vec::new(),
                steering: false,
                external_content: false,
                observed_at: 20_004,
                reply_to_item_id: None,
                actor: None,
            }],
            now_secs: 20_004,
        })
        .unwrap();

    // 2. Create blank conversation (0 settled turns) with title and an open turn.
    runtime
        .create_conversation(CreateConversationIntent {
            key: blank_key.clone(),
            title: Some("新建空白会话".to_string()),
            external_thread_id: None,
            now_secs: 20_005,
        })
        .unwrap();
    runtime
        .begin_turn(BeginTurnIntent {
            key: blank_key.clone(),
            turn_id: "turn-blank-open".to_string(),
            parent_turn_id: None,
            supersedes_turn_id: None,
            stale_open_turn_policy: StaleOpenTurnPolicy::Reject,
            source: turn_source(),
            actor: None,
            mounted_relationship_id: None,
            host_refs: Vec::new(),
            initial_items: vec![TranscriptItemInput::UserMessage {
                text: "空白会话第一条".to_string(),
                attachments: Vec::new(),
                steering: false,
                external_content: false,
                observed_at: 20_006,
                reply_to_item_id: None,
                actor: None,
            }],
            now_secs: 20_006,
        })
        .unwrap();

    // HostUi and RawOwnerOnly expose title and active_turn_id for both settled and blank entries.
    for view in [
        TranscriptReplayView::HostUi,
        TranscriptReplayView::RawOwnerOnly,
    ] {
        let report = runtime
            .list_conversations(MemoryConversationListRequest {
                channel_id: Some(CHANNEL.to_string()),
                lifecycle: TranscriptCatalogLifecycle::ActiveAndArchived,
                limit: 20,
                cursor: None,
                view,
            })
            .unwrap();
        let active_entry = report
            .page
            .conversations
            .iter()
            .find(|e| e.key == active_key)
            .expect("conv-active must be listed");
        assert_eq!(active_entry.title.as_deref(), Some("架构联调会话"));
        assert_eq!(active_entry.active_turn_id.as_deref(), Some("turn-open-2"));

        let blank_entry = report
            .page
            .conversations
            .iter()
            .find(|e| e.key == blank_key)
            .expect("conv-blank must be listed");
        assert_eq!(blank_entry.title.as_deref(), Some("新建空白会话"));
        assert_eq!(
            blank_entry.active_turn_id.as_deref(),
            Some("turn-blank-open")
        );
    }

    // ModelContext and Export must NEVER leak host-authored title or active_turn_id.
    for view in [
        TranscriptReplayView::ModelContext,
        TranscriptReplayView::Export,
    ] {
        let report = runtime
            .list_conversations(MemoryConversationListRequest {
                channel_id: Some(CHANNEL.to_string()),
                lifecycle: TranscriptCatalogLifecycle::ActiveAndArchived,
                limit: 20,
                cursor: None,
                view,
            })
            .unwrap();
        assert!(!report.page.conversations.is_empty());
        for entry in &report.page.conversations {
            assert_eq!(
                entry.title, None,
                "title must be None for view {view:?} on {:?}",
                entry.key
            );
            assert_eq!(
                entry.active_turn_id, None,
                "active_turn_id must be None for view {view:?} on {:?}",
                entry.key
            );
        }
    }

    // Finishing the open turn clears active_turn_id while preserving title on HostUi.
    runtime
        .append_turn_items(AppendTurnItemsIntent {
            key: active_key.clone(),
            turn_id: "turn-open-2".to_string(),
            append_op_id: "op-open-2".to_string(),
            items: vec![TranscriptItemInput::AssistantMessage {
                text: "第二轮完成".to_string(),
                attachments: Vec::new(),
                settlement: AssistantMessageSettlement::Complete,
                observed_at: 20_007,
                reply_to_item_id: None,
                actor: None,
                external_content: false,
            }],
            perception_source_uses: Vec::new(),
            external_content_manifest: None,
            now_secs: 20_007,
        })
        .unwrap();
    runtime
        .finish_turn(
            FinishTurnIntent {
                key: active_key.clone(),
                turn_id: "turn-open-2".to_string(),
                terminal_status: TurnTerminalStatus::Completed,
                execution_observation: None,
                learning_input: None,
                selection_receipt_id: None,
                now_secs: 20_007,
            },
            None,
        )
        .unwrap();

    let after = runtime
        .list_conversations(MemoryConversationListRequest {
            channel_id: Some(CHANNEL.to_string()),
            lifecycle: TranscriptCatalogLifecycle::ActiveAndArchived,
            limit: 20,
            cursor: None,
            view: TranscriptReplayView::HostUi,
        })
        .unwrap();
    let active_after = after
        .page
        .conversations
        .iter()
        .find(|e| e.key == active_key)
        .unwrap();
    assert_eq!(active_after.title.as_deref(), Some("架构联调会话"));
    assert_eq!(active_after.active_turn_id, None);

    let _ = std::fs::remove_dir_all(&root);
}
