#![allow(dead_code, unused_imports)]
use super::*;

use super::*;

use bm_core::feature_gate::ProfileId;

#[cfg(feature = "nonproduction-replay-harness")]
use bm_core::orchestrator::PressureLevel;

#[cfg(feature = "nonproduction-replay-harness")]
use bm_core::resource::{RuntimeResourceObservation, RuntimeResourceProbe};

#[cfg(feature = "nonproduction-replay-harness")]
use std::sync::atomic::{AtomicU64, Ordering};

struct SyntheticStoreDir(std::path::PathBuf);

impl SyntheticStoreDir {
    fn create(label: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "bm-mutation-operation-{label}-{}-{}",
            std::process::id(),
            current_unix_nanos()
        ));
        std::fs::create_dir_all(&path).expect("create synthetic store directory");
        Self(path)
    }
}

impl Drop for SyntheticStoreDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn native_production_profile() -> ProfileId {
    #[cfg(target_os = "macos")]
    return ProfileId::DesktopMacosEmbeddedSdk;
    #[cfg(target_os = "windows")]
    return ProfileId::DesktopWindowsEmbeddedSdk;
    #[cfg(target_os = "linux")]
    return ProfileId::DesktopLinuxEmbeddedSdk;
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    compile_error!("store preparation tests require a supported host target");
}

fn snapshot_source_delta() -> CanonicalTurnDelta {
    use bm_core::memory::*;
    CanonicalTurnDelta {
        turn_id: "forged-deleted".into(),
        conversation: ConversationScope {
            channel: "desktop".into(),
            chat_id: "chat-a".into(),
            conversation_id: Some("conversation-a".into()),
        },
        subject: "subject-a".into(),
        delivery_status: MemoryTurnDeliveryStatus::Delivered,
        source: MemoryTurnSource {
            ingress: IngressKind::User,
            channel: "desktop".into(),
            provider: None,
            protocol: MemoryTurnProtocol::Native,
            endpoint: None,
            model_alias: None,
            model_resolved: None,
            request_id: None,
            client_conversation_hint: None,
        },
        actor: None,
        input_messages: vec![TranscriptInputMessage::user("retained private text")],
        assistant_messages: vec![TranscriptAssistantMessage::complete(
            TranscriptInputMessage::assistant("retained private reply"),
        )],
        tool_observations: Vec::new(),
        external_content_used: false,
        candidate_ids: Vec::new(),
    }
}

fn snapshot_deleted_record() -> TranscriptTurnRecord {
    let delta = snapshot_source_delta();
    let key = ConversationKey::from_delta("space-a", &delta).unwrap();
    let mut record = TranscriptTurnRecord::from_delta(&key, 1, &delta, Vec::new(), 10).unwrap();
    record.apply_lifecycle_transition(TranscriptLifecycleTransition::DeleteRaw, 11);
    record
}

#[test]
fn governance_source_count_uses_the_leased_turn_position_for_prefix_suffix_and_head() {
    let platform =
        StorePlatform::open(StoreBackendConfig::in_memory(native_production_profile()).unwrap())
            .unwrap()
            .with_runtime_event_scope(
                StoreEventScope::new("agent-a", "owner-a", "desktop", "chat-a")
                    .with_memory_space("space-a")
                    .with_subject("subject-a")
                    .with_conversation("conversation-a"),
            );
    let mut delta = snapshot_source_delta();
    let key = ConversationKey::from_delta("space-a", &delta).unwrap();
    let mut positions = Vec::new();
    let mut total = 0;
    // Cross one transcript page and vary each source's message count.
    for index in 0..70 {
        delta.turn_id = format!("leased-{index}");
        delta.input_messages = (0..=index % 3)
            .map(|i| TranscriptInputMessage::user(format!("turn {index} input {i}")))
            .collect();
        let record =
            TranscriptTurnRecord::from_delta(&key, 0, &delta, Vec::new(), 100 + index).unwrap();
        platform.append_turn(&record).unwrap();
        total += record.input_messages.len() + record.assistant_messages.len();
        positions.push(total);
    }
    for index in [0, 3, 34, 35, 63, 67, 69] {
        let record = platform
            .get_turn(&key, "subject-a", &format!("leased-{index}"))
            .unwrap()
            .unwrap();
        assert_eq!(
            platform.governance_source_message_count(&record).unwrap(),
            positions[index],
            "leased source {index}"
        );
    }
}

#[cfg(all(
    target_os = "macos",
    feature = "profile-desktop-macos-standalone-memory",
    not(feature = "nonproduction-replay-harness")
))]
#[test]
fn governed_recall_reads_only_the_registered_ledgers_for_visible_archive_chats() {
    use crate::{
        MemoryIdentity, MemoryRecallRequest, MemoryRecallTemporalOperation, MemoryRuntime,
        MemoryScope, MemoryStoreHandle, MemoryTranscriptCommitRequest,
    };
    let store = MemoryStoreHandle::open(
        StoreBackendConfig::in_memory(ProfileId::DesktopMacosStandaloneMemory).unwrap(),
    )
    .unwrap();
    let mount = |subject: &str, channel: &str, chat: &str, conversation: &str| {
        MemoryRuntime::builder()
            .identity(MemoryIdentity::new("agent-a", "owner-a").unwrap())
            .subject_id(subject)
            .scope(
                MemoryScope::new(channel, chat)
                    .unwrap()
                    .with_conversation_id(conversation)
                    .unwrap(),
            )
            .store(store.clone())
            .build()
            .unwrap()
    };
    let reader = mount("subject-a", "desktop", "reader", "reader-room");
    for (chat, conv) in [
        ("evidence", "transcript-a"),
        ("neighbor", "transcript-b"),
        ("cross-channel", "transcript-c"),
    ] {
        let source = mount("subject-a", "desktop", chat, conv);
        let mut turn = snapshot_source_delta();
        turn.conversation.chat_id = chat.to_owned();
        turn.conversation.conversation_id = Some(conv.into());
        source
            .commit_transcript(MemoryTranscriptCommitRequest {
                turn,
                host_refs: Vec::new(),
            })
            .unwrap();
    }
    for (subject, channel, chat, conv, marker) in [
        (
            "subject-a",
            "desktop",
            "evidence",
            "transcript-a",
            "ledgerquartz permissible",
        ),
        (
            "subject-b",
            "desktop",
            "neighbor",
            "transcript-b",
            "ledgerquartz forbidden subject",
        ),
        (
            "subject-a",
            "alternate",
            "cross-channel",
            "transcript-c",
            "ledgerquartz forbidden channel",
        ),
    ] {
        let owner = mount(subject, channel, chat, conv);
        let key = ConversationKey::new(owner.memory_space_id(), channel, conv).unwrap();
        let ledger = TurnLedger {
            req_id: format!("req-{chat}"),
            channel: channel.into(),
            user_preview: marker.into(),
            ..TurnLedger::default()
        };
        owner
            .finalize_unified_turn(
                bm_core::memory::BeginTurnIntent {
                    key: key.clone(),
                    turn_id: format!("turn-{chat}"),
                    initial_items: vec![bm_core::memory::TranscriptItemInput::UserMessage {
                        text: marker.into(),
                        attachments: Vec::new(),
                        steering: false,
                        observed_at: 10_000,
                        reply_to_item_id: None,
                        actor: None,
                        external_content: false,
                    }],
                    stale_open_turn_policy: bm_core::memory::StaleOpenTurnPolicy::Reject,
                    parent_turn_id: None,
                    supersedes_turn_id: None,
                    actor: None,
                    source: bm_core::memory::MemoryTurnSource {
                        ingress: bm_core::memory::IngressKind::User,
                        channel: channel.into(),
                        provider: Some("native".into()),
                        protocol: bm_core::memory::MemoryTurnProtocol::Native,
                        endpoint: None,
                        model_alias: None,
                        model_resolved: None,
                        request_id: Some(format!("req-{chat}")),
                        client_conversation_hint: None,
                    },
                    mounted_relationship_id: Some(chat.into()),
                    host_refs: Vec::new(),
                    now_secs: 10_000,
                },
                Vec::new(),
                bm_core::memory::TurnTerminalStatus::Completed,
                Some(Box::new(bm_core::memory::TurnExecutionObservation {
                    key,
                    mounted_subject_id: subject.into(),
                    relationship_id: Some(chat.into()),
                    turn_id: format!("turn-{chat}"),
                    turn_seq: 1,
                    observed_at: 10_001,
                    ledger: Box::new(ledger),
                })),
                None,
                None,
            )
            .unwrap();
    }
    let result = reader
        .recall(MemoryRecallRequest {
            query: "ledgerquartz".into(),
            limit: 4,
            structured_query_facets: Vec::new(),
            tool_registry_refs: Vec::new(),
            temporal_operation: MemoryRecallTemporalOperation::Current,
        })
        .unwrap();
    let hits = result.working.archive_hits;
    assert!(
        hits.iter()
            .any(|hit| hit.locator.chat_id.as_deref() == Some("evidence")
                && hit.excerpt.contains("permissible")),
        "{hits:?}"
    );
    assert!(hits.iter().all(|hit| !hit.excerpt.contains("forbidden")));
}

fn snapshot_attr(record: &TranscriptTurnRecord) -> TranscriptAttrEnvelope {
    use bm_core::memory::*;
    TranscriptAttrEnvelope {
        attr_id: "retained-attr".into(),
        target: TranscriptAttrTarget {
            key: record.key.clone(),
            scope: TranscriptAttrScope::Turn,
            turn_id: record.turn_id.clone(),
            message_id: None,
        },
        key: "host.example.note".into(),
        value_kind: TranscriptAttrValueKind::String,
        schema_ref: None,
        value: serde_json::json!("retained private text"),
        visibility: HostRefVisibility::HostUi,
        source: TranscriptAttrSource {
            writer: "host".into(),
            source_kind: TranscriptAttrSourceKind::HostReported,
            written_at: 11,
            audit_reason: "source".into(),
        },
        governance: TranscriptAttrGovernance {
            max_value_bytes: 4096,
            redaction_policy: TranscriptAttrRedactionPolicy::FollowTranscript,
            export_allowed: false,
        },
        links: Vec::new(),
        created_at: 11,
        updated_at: 11,
    }
}

fn governance_job_and_index(
    now_secs: u64,
) -> (PostTurnGovernanceJob, PostTurnGovernanceScopeIndexV4) {
    let identity = PostTurnGovernanceIdentityV2::new(
        "space:closure",
        "subject:closure",
        "channel",
        "chat",
        "conversation",
        "turn",
    )
    .expect("governance identity");
    let job = PostTurnGovernanceJob::pending(
        identity.clone(),
        1,
        "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
        PostTurnGovernanceExecutionBindingV1::Unbound,
        PostTurnGovernancePrivacyAuthorityV1 {
            policy_schema_version: 1,
            exact_policy_digest:
                "sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc"
                    .to_string(),
        },
        Vec::new(),
        0,
        5,
        now_secs,
    )
    .expect("governance job");
    let mut index = PostTurnGovernanceScopeIndexV4::empty(&identity, now_secs);
    index
        .active_jobs
        .push(PostTurnGovernanceJobRefV2::from_job(&job));
    index.validate().expect("governance index");
    (job, index)
}

fn governance_binding_and_index(
    now_secs: u64,
) -> (
    PostTurnGovernanceBindingSnapshotV1,
    PostTurnGovernanceBindingRevisionIndexV1,
) {
    let snapshot = PostTurnGovernanceBindingSnapshotV1::new(
        "test-owner",
        "primary-provider",
        1,
        PostTurnGovernanceProviderProtocolV1::OllamaNative,
        "http://127.0.0.1:11434/api",
        "qwen3:8b",
        None,
        30_000,
        4096,
        1024,
        1,
        now_secs,
    )
    .expect("binding snapshot");
    let mut index = PostTurnGovernanceBindingRevisionIndexV1::empty(&snapshot);
    index
        .revisions
        .push(PostTurnGovernanceBindingRevisionRefV1::from_snapshot(
            &snapshot,
        ));
    index.validate().expect("binding index");
    (snapshot, index)
}

#[cfg(feature = "nonproduction-replay-harness")]
struct ControlledResourceProbe {
    ttl_ms: u64,
    memory_available_bytes: AtomicU64,
    firmware_memory: bool,
}

#[cfg(feature = "nonproduction-replay-harness")]
impl ControlledResourceProbe {
    fn new(ttl_ms: u64, firmware_memory: bool) -> Self {
        Self {
            ttl_ms,
            memory_available_bytes: AtomicU64::new(if firmware_memory {
                512 * 1024
            } else {
                512 * 1024 * 1024
            }),
            firmware_memory,
        }
    }

    fn contract_memory_budget(&self) {
        self.memory_available_bytes.store(
            if self.firmware_memory {
                128 * 1024
            } else {
                128 * 1024 * 1024
            },
            Ordering::Release,
        );
    }
}

#[cfg(feature = "nonproduction-replay-harness")]
impl RuntimeResourceProbe for ControlledResourceProbe {
    fn probe(&self, now_secs: u64) -> Result<RuntimeResourceObservation> {
        Ok(RuntimeResourceObservation {
            observed_at_unix_secs: now_secs,
            ttl_ms: self.ttl_ms,
            stale: false,
            pressure: PressureLevel::Normal,
            available_parallelism: Some(4),
            memory_total_bytes: (!self.firmware_memory).then_some(1024 * 1024 * 1024),
            memory_available_bytes: (!self.firmware_memory)
                .then(|| self.memory_available_bytes.load(Ordering::Acquire)),
            internal_heap_free_bytes: self
                .firmware_memory
                .then(|| self.memory_available_bytes.load(Ordering::Acquire)),
            internal_heap_minimum_free_bytes: self.firmware_memory.then_some(64 * 1024),
            internal_heap_largest_block_bytes: self.firmware_memory.then_some(64 * 1024),
            psram_total_bytes: self.firmware_memory.then_some(8 * 1024 * 1024),
            psram_free_bytes: self.firmware_memory.then_some(4 * 1024 * 1024),
            psram_largest_block_bytes: self.firmware_memory.then_some(2 * 1024 * 1024),
            storage_total_bytes: Some(1024 * 1024 * 1024),
            storage_available_bytes: Some(512 * 1024 * 1024),
            unavailable_reason: None,
            unavailable_detail: None,
        })
    }
}

#[cfg(feature = "nonproduction-replay-harness")]
fn admission_test_platforms(
    _root: &std::path::Path,
    ttl_ms: u64,
) -> Vec<(String, StorePlatform, Arc<ControlledResourceProbe>)> {
    let host = native_production_profile();
    let configs = vec![
        (
            "in_memory".to_string(),
            StoreBackendConfig::in_memory(host).expect("in-memory config"),
        ),
        (
            "embedded".to_string(),
            StoreBackendConfig::embedded(ProfileId::EspStandaloneMemory).expect("embedded config"),
        ),
    ];
    #[cfg(feature = "sqlite-store")]
    let configs = configs
        .into_iter()
        .chain(std::iter::once((
            "sqlite".to_string(),
            StoreBackendConfig::sqlite(_root.join("sqlite.db"), host).expect("sqlite config"),
        )))
        .collect::<Vec<_>>();
    configs
        .into_iter()
        .map(|(name, config)| {
            let firmware_memory = name == "embedded";
            let probe = Arc::new(ControlledResourceProbe::new(ttl_ms, firmware_memory));
            let platform = StorePlatform::open_with_nonproduction_probe(
                config,
                Arc::clone(&probe) as Arc<dyn RuntimeResourceProbe>,
            )
            .unwrap_or_else(|error| panic!("open {name} admission fixture: {error}"));
            (name, platform, probe)
        })
        .collect()
}

#[cfg(feature = "nonproduction-replay-harness")]
fn admission_write_request(case_name: &str) -> StoreTransactionRequest {
    StoreTransactionRequest::new(
        format!("admission-write-{case_name}"),
        Vec::new(),
        vec![StoreEngineMutation::PutJson {
            namespace: "admission_contract".to_string(),
            key: case_name.to_string(),
            value: serde_json::json!({"case": case_name}),
        }],
        None,
    )
}

#[cfg(feature = "nonproduction-replay-harness")]
fn empty_scoped_replace() -> StoreScopedProjectionReplaceRequest {
    StoreScopedProjectionReplaceRequest {
        scope: StoreScopedProjectionScope::subject("space:admission", "subject:admission")
            .expect("scope"),
        json_namespaces: Vec::new(),
        json_docs: Vec::new(),
        events: Vec::new(),
        preserve_protected_owner_state: false,
        source_closure: None,
    }
}

mod part1;
mod part2;
mod subject_authority_contract;

mod evidence_withdrawal;
