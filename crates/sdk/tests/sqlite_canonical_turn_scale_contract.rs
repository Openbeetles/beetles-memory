#![cfg(all(
    target_os = "macos",
    feature = "profile-desktop-macos-standalone-memory",
    not(feature = "nonproduction-replay-harness")
))]

use bm_sdk::*;
use rusqlite::{Connection, OpenFlags};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

const CHANNEL: &str = "sdk.direct";
const CHAT: &str = "canonical-switch";
const PROFILE: ProfileId = ProfileId::DesktopMacosStandaloneMemory;

struct Fixture {
    root: PathBuf,
}

impl Fixture {
    fn create() -> Self {
        let base = std::env::var_os("BM_TEST_SQLITE_FIXTURE_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let suffix = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let root = base.join(format!(
            "bm-canonical-{}-{nonce}-{suffix}",
            std::process::id()
        ));
        std::fs::create_dir(&root).unwrap();
        Self { root }
    }

    fn db(&self) -> PathBuf {
        self.root.join("memory.sqlite3")
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.root).expect("remove this test's isolated SQLite files");
    }
}

fn open(path: &Path, conversation: Option<&str>) -> MemoryRuntime {
    let store =
        MemoryStoreHandle::open(StoreBackendConfig::sqlite(path, PROFILE).unwrap()).unwrap();
    mount(store, CHAT, conversation)
}

fn mount(store: MemoryStoreHandle, chat: &str, conversation: Option<&str>) -> MemoryRuntime {
    let mut scope = MemoryScope::new(CHANNEL, chat).unwrap();
    if let Some(id) = conversation {
        scope = scope.with_conversation_id(id).unwrap();
    }
    // Register sibling agents before the first mount pins the authority root.
    // A later mount must not grant itself access or revoke the active reader.
    let mut registry = SubjectRegistry::single_agent_default("scale-owner", "scale-agent").unwrap();
    for sibling in ["another-archive-subject", "other-subject"] {
        registry
            .upsert_subject(SubjectDescriptor::agent_persona(sibling, sibling))
            .unwrap();
    }
    let runtime = MemoryRuntime::builder()
        .identity(MemoryIdentity::new("scale-agent", "scale-owner").unwrap())
        .subject_registry(registry)
        .scope(scope)
        .store(store)
        .build()
        .unwrap();
    assert_eq!(runtime.capabilities().profile, PROFILE);
    runtime
}

fn turn(runtime: &MemoryRuntime, conv: &str, ordinal: usize) -> CanonicalTurnDelta {
    CanonicalTurnDelta {
        turn_id: format!("turn-{ordinal}"),
        conversation: ConversationScope {
            channel: CHANNEL.into(),
            chat_id: runtime.scope().chat_id.clone(),
            conversation_id: Some(conv.into()),
        },
        subject: runtime.subject_id().into(),
        delivery_status: MemoryTurnDeliveryStatus::Delivered,
        source: MemoryTurnSource {
            ingress: IngressKind::User,
            channel: CHANNEL.into(),
            protocol: MemoryTurnProtocol::Native,
            provider: None,
            endpoint: None,
            model_alias: None,
            model_resolved: None,
            request_id: None,
            client_conversation_hint: None,
        },
        actor: None,
        input_messages: vec![TranscriptInputMessage::user(format!(
            "input {conv} turn {ordinal}"
        ))],
        assistant_messages: vec![TranscriptAssistantMessage::complete(
            TranscriptInputMessage::assistant(format!("reply {conv} turn {ordinal}")),
        )],
        tool_observations: Vec::new(),
        external_content_used: false,
        candidate_ids: Vec::new(),
    }
}

fn finalize(runtime: &MemoryRuntime, turn: CanonicalTurnDelta) -> MemoryTurnFinalizeReport {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    if runtime
        .runtime_resource_snapshot()
        .is_expired(now.saturating_add(5))
    {
        runtime.refresh_runtime_resource_snapshot().unwrap();
    }
    let id = turn.turn_id.clone();
    runtime
        .finalize_turn(finalize_request(turn))
        .unwrap_or_else(|error| panic!("finalize {id}: {error}"))
}

fn finalize_request(turn: CanonicalTurnDelta) -> MemoryTurnFinalizeRequest {
    MemoryTurnFinalizeRequest {
        turn,
        learning: PostTurnLearningInputV3::empty(),
        pressure: PressureLevel::Normal,
        mode_input: RuntimeLifecycleModeInput::default(),
    }
}

fn project(runtime: &MemoryRuntime, limit: usize) -> MemoryProjectionOutput {
    runtime
        .project(MemoryProjectionRequest {
            binding: ProceduralProjectionBindingV1::Preview,
            temporal_operation: MemoryRecallTemporalOperation::Current,
            user_query: "what did we discuss".into(),
            system_max_len: 4096,
            recent_messages_limit: limit,
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
            structured_query_facets: Vec::new(),
            tool_registry_refs: Vec::new(),
        })
        .unwrap()
}

fn shadow_rows(path: &Path) -> i64 {
    Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .unwrap()
        .query_row(
            "SELECT count(*) FROM bm_kv WHERE namespace='session'",
            [],
            |row| row.get(0),
        )
        .unwrap()
}

#[test]
fn production_recent_window_saturates_at_128_without_a_session_copy() {
    let fixture = Fixture::create();
    let path = fixture.db();
    let main = open(&path, Some("window"));
    let mut seed = turn(&main, "window", 0);
    seed.input_messages = (0..126)
        .map(|n| TranscriptInputMessage::user(format!("settled {n}")))
        .collect();
    let first = main
        .commit_transcript(MemoryTranscriptCommitRequest {
            turn: seed,
            host_refs: Vec::new(),
        })
        .unwrap();
    assert_eq!(
        (
            first.session_commit.before_count,
            first.session_commit.after_count
        ),
        (0, 127)
    );
    let mut boundary = turn(&main, "window", 1);
    boundary.delivery_status = MemoryTurnDeliveryStatus::UserOnly;
    boundary.assistant_messages.clear();
    let at_128 = finalize(&main, boundary);
    assert_eq!(
        (
            at_128.session_commit.before_count,
            at_128.session_commit.after_count
        ),
        (127, 128)
    );

    let mut interrupted = turn(&main, "window", 2);
    interrupted.delivery_status = MemoryTurnDeliveryStatus::Cancelled;
    interrupted
        .assistant_messages
        .push(TranscriptAssistantMessage::interrupted_delivered_prefix(
            TranscriptInputMessage::assistant("settled prefix"),
        ));
    let committed = finalize(&main, interrupted.clone());
    assert_eq!(
        (
            committed.session_commit.before_count,
            committed.session_commit.after_count
        ),
        (128, 128)
    );
    assert_eq!(committed.session_commit.committed_messages.len(), 3);
    assert_eq!(committed.transcript_commit.unwrap().after_count, 3);
    let retried = finalize(&main, interrupted.clone());
    assert!(!retried.session_commit.committed);
    assert_eq!(
        (
            retried.session_commit.before_count,
            retried.session_commit.after_count
        ),
        (128, 128)
    );
    assert!(retried.session_commit.committed_messages.is_empty());
    interrupted.input_messages[0].content.push_str(" divergent");
    assert!(main
        .commit_transcript(MemoryTranscriptCommitRequest {
            turn: interrupted,
            host_refs: Vec::new()
        })
        .is_err());
    let output = project(&main, 3);
    let recent = output.provider_payload().recent_messages();
    assert_eq!(
        recent
            .iter()
            .map(|m| m.content.as_str())
            .collect::<Vec<_>>(),
        [
            "input window turn 2",
            "reply window turn 2",
            "settled prefix"
        ]
    );

    let other = open(&path, Some("other"));
    let isolated = finalize(&other, turn(&other, "other", 2));
    assert_eq!(
        (
            isolated.session_commit.before_count,
            isolated.session_commit.after_count
        ),
        (0, 2),
        "a conversation sharing this chat inherited another conversation's window"
    );
    let batch = main
        .finalize_turn_batch(MemoryTurnBatchFinalizeRequest {
            items: vec![MemoryTurnBatchFinalizeItem {
                turn: turn(&main, "window", 3),
                learning: PostTurnLearningInputV3::empty(),
            }],
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
        })
        .unwrap();
    assert_eq!(batch.committed_count, 1);
    assert_eq!(batch.turn_reports[0].after_count, 4);
    assert_eq!(
        shadow_rows(&path),
        0,
        "canonical SDK writes must not store a second copy of message bodies"
    );
}

#[test]
fn production_recent_window_skips_a_full_page_of_non_model_messages() {
    let fixture = Fixture::create();
    let path = fixture.db();
    let runtime = open(&path, Some("governed"));
    finalize(&runtime, turn(&runtime, "governed", 0));
    for ordinal in 1..=65 {
        let mut private = turn(&runtime, "governed", ordinal);
        private.input_messages = vec![TranscriptInputMessage::new(
            "user",
            format!("private-window-{ordinal}"),
            MemoryEvidenceAuthority::PrivateGardenInternal,
        )];
        private.assistant_messages.clear();
        private.delivery_status = MemoryTurnDeliveryStatus::UserOnly;
        let report = runtime
            .commit_transcript(MemoryTranscriptCommitRequest {
                turn: private,
                host_refs: Vec::new(),
            })
            .unwrap();
        assert!(report.transcript_commit.unwrap().committed);
    }
    let last = turn(&runtime, "governed", 66);
    finalize(&runtime, last);
    runtime
        .request_transcript_lifecycle(MemoryTranscriptLifecycleRequest {
            memory_space_id: runtime.memory_space_id().into(),
            channel_id: CHANNEL.into(),
            conversation_id: "governed".into(),
            turn_id: Some("turn-66".into()),
            transition: TranscriptLifecycleTransition::Mask,
            reason: "opening retained public history".into(),
        })
        .unwrap();
    drop(runtime);
    let reopened = open(&path, Some("governed"));
    let visible = project(&reopened, 2);
    let messages: Vec<&str> = visible
        .provider_payload()
        .recent_messages()
        .iter()
        .map(|m| m.content.as_str())
        .collect();
    assert_eq!(messages, ["input governed turn 0", "reply governed turn 0"]);
    assert_eq!(shadow_rows(&path), 0);
}

struct LocalModel;

#[test]
fn production_pinned_archive_window_reads_cross_chat_sources_and_reports_a_damaged_directory() {
    let fixture = Fixture::create();
    let path = fixture.db();
    let store =
        MemoryStoreHandle::open(StoreBackendConfig::sqlite(&path, PROFILE).unwrap()).unwrap();
    let reader = mount(store.clone(), "reader", Some("reader-room"));
    // A conversation identity may equal another chat's alias in this scope.
    let other_chat = mount(store.clone(), "archive", Some("reader"));
    let second_alias = mount(store.clone(), "archive-two", Some("reader"));
    let other_subject = MemoryRuntime::builder()
        .identity(MemoryIdentity::new("scale-agent", "scale-owner").unwrap())
        .subject_id("other-subject")
        .scope(
            MemoryScope::new(CHANNEL, "archive")
                .unwrap()
                .with_conversation_id("reader")
                .unwrap(),
        )
        .store(store)
        .build()
        .unwrap();
    for (runtime, sequence, marker) in [
        (&other_chat, 1, "quartzphyr cobalt permitted"),
        (&second_alias, 2, "quartzphyr cobalt chronicle"),
        (&other_subject, 1, "quartzphyr cobalt forbidden"),
    ] {
        let mut source = turn(runtime, "reader", sequence);
        source.input_messages = vec![TranscriptInputMessage::user(marker)];
        runtime
            .commit_transcript(MemoryTranscriptCommitRequest {
                turn: source,
                host_refs: Vec::new(),
            })
            .unwrap();
    }
    let request = MemoryRecallRequest {
        query: "quartzphyr cobalt".into(),
        limit: 4,
        structured_query_facets: Vec::new(),
        tool_registry_refs: Vec::new(),
        temporal_operation: MemoryRecallTemporalOperation::Current,
    };
    let report = reader.recall(request.clone()).unwrap();
    assert!(report
        .working
        .archive_query_report
        .candidate_chat_limit
        .is_some());
    let hits = &report.working.archive_hits;
    let permitted = hits
        .iter()
        .find(|hit| hit.excerpt.contains("permitted"))
        .unwrap_or_else(|| panic!("missing the permitted canonical conversation: {hits:?}"));
    assert_eq!(permitted.locator.chat_id.as_deref(), Some("archive"));
    assert_eq!(permitted.locator.conversation_id.as_deref(), Some("reader"));
    let chronicle = hits
        .iter()
        .find(|hit| hit.excerpt.contains("chronicle"))
        .expect("second source alias");
    assert_eq!(chronicle.locator.chat_id.as_deref(), Some("archive-two"));
    assert_eq!(chronicle.locator.conversation_id.as_deref(), Some("reader"));
    assert!(hits.iter().all(|hit| !hit.excerpt.contains("forbidden")));
    let connection = Connection::open(&path).unwrap();
    let changed = connection.execute(
        "UPDATE bm_kv_rows SET value_json=json_set(value_json,
           '$.active_or_archived_count', json_extract(value_json,'$.active_or_archived_count')+1,
           '$.owner_active_or_archived_count', json_extract(value_json,'$.owner_active_or_archived_count')+1,
           '$.entry_count', json_extract(value_json,'$.entry_count')+1)
         WHERE namespace='conversation_catalog_states' AND json_extract(value_json,'$.mounted_subject_id')=?1 AND json_extract(value_json,'$.channel_id')=?2",
        [reader.subject_id(),CHANNEL],
    ).unwrap();
    assert_eq!(changed, 1);
    let result = reader.recall(request);
    let err =
        result.expect_err("a missing row on the pinned catalog must surface through public recall");
    assert_eq!(err.stage(), "store_catalog_read_session");
}

impl bm_core::llm::LlmHttpClient for LocalModel {
    fn do_post(
        &mut self,
        _: &str,
        _: &[(&str, &str)],
        _: &[u8],
    ) -> bm_core::Result<(u16, bm_core::platform::ResponseBody)> {
        panic!("this workload uses the in-process governance model")
    }
}

impl bm_core::llm::LlmClient for LocalModel {
    fn chat(
        &self,
        _: &mut dyn bm_core::llm::LlmHttpClient,
        system: &str,
        _: &[bm_core::llm::Message],
        _: Option<&[bm_core::llm::ToolSpec]>,
        _: bm_core::llm::ToolChoicePolicy,
    ) -> bm_core::Result<bm_core::llm::LlmResponse> {
        let content = if system.contains("persona interpretation") {
            r#"{"decision":"no_change"}"#
        } else if system.contains("private garden") {
            "null"
        } else if system.contains("inward autonomy runtime") {
            "{}"
        } else {
            "[]"
        };
        Ok(bm_core::llm::LlmResponse {
            content: content.into(),
            stop_reason: bm_core::llm::StopReason::EndTurn,
            tool_calls: None,
        })
    }
}

fn install_workload_binding(runtime: &MemoryRuntime) {
    runtime
        .install_governance_binding(MemoryGovernanceBindingInstallRequest {
            source_owner_id: "synthetic-fixture".into(),
            source_config_id: "local-governance-model".into(),
            source_revision: 1,
            protocol: PostTurnGovernanceProviderProtocolV1::OpenAiCompatible,
            endpoint: "http://127.0.0.1/fixture".into(),
            model_id: "local-no-change".into(),
            credential_reference: None,
            request_timeout_ms: 5000,
            max_input_tokens: 8192,
            max_output_tokens: 512,
            provider_permission_generation: 1,
        })
        .unwrap();
}

impl GovernanceExecutionPort for LocalModel {
    fn execute(
        &mut self,
        envelope: &AuthorizedGovernanceEnvelope,
        binding: &ImmutableGovernanceExecutionBinding,
        egress: &GovernanceEgressAuthority,
        operation: &mut dyn GovernanceExecutionOperation,
    ) -> std::result::Result<(), GovernanceExecutionPortFailure> {
        assert_eq!(envelope.binding_id, binding.binding_id);
        egress.revalidate_before_egress()?;
        operation.run(self, &LocalModel).map_err(|error| {
            eprintln!("governance operation {} failed: {error:?}", envelope.job_id);
            GovernanceExecutionPortFailure::Other(error)
        })
    }
}

fn complete(engine: &MemoryLearningEngine, job_id: &str) {
    let outcome = *engine
        .run_due_cycle(
            MemoryLearningCycleRequest {
                lease_owner: "official-scale-worker".into(),
                lease_duration_secs: 90,
            },
            &mut LocalModel,
        )
        .unwrap()
        .outcome;
    let MemoryLearningCycleOutcome::Completed(result) = outcome else {
        panic!("governance job {job_id} did not complete: {outcome:?}");
    };
    assert_eq!(result.job.job_id, job_id);
    assert_eq!(result.job.status, PostTurnGovernanceJobStatusV2::Succeeded);
    assert!(result.job.receipt.is_some());
}

#[test]
#[ignore = "executes and verifies more than the full semantic governance terminal window"]
fn production_governance_rotates_recent_terminal_refs_and_preserves_jobs() {
    let fixture = Fixture::create();
    let path = fixture.db();
    let runtime = Arc::new(open(&path, None));
    install_workload_binding(&runtime);
    let engine = MemoryLearningEngine::attach(Arc::clone(&runtime)).unwrap();
    let mut jobs = Vec::new();
    for ordinal in 0..270 {
        let conv = format!("conversation-{}", ordinal % 16);
        let committed = finalize(&runtime, turn(&runtime, &conv, ordinal));
        complete(
            &engine,
            committed.memory_consolidation.job_id.as_deref().unwrap(),
        );
        jobs.push(committed.memory_consolidation.job_id.unwrap());
    }
    drop(engine);
    drop(runtime);
    let runtime = open(&path, None);
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let index: String = db
        .query_row(
            "SELECT value_json FROM bm_kv WHERE namespace=?1",
            [bm_core::memory::POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE],
            |row| row.get(0),
        )
        .unwrap();
    let index: bm_core::memory::PostTurnGovernanceScopeIndexV4 =
        serde_json::from_str(&index).unwrap();
    assert_eq!(
        index.recent_terminal_jobs.len(),
        bm_core::memory::MAX_POST_TURN_GOVERNANCE_RECENT_TERMINAL_JOBS
    );
    assert!(index.active_jobs.is_empty());
    let retired = jobs
        .iter()
        .find(|job| {
            index
                .recent_terminal_jobs
                .iter()
                .all(|recent| &recent.job_id != *job)
        })
        .expect("at least one real job left the retained window");
    for id in [retired, jobs.last().unwrap()] {
        let job = runtime
            .governance_job_status(MemoryGovernanceJobStatusRequest { job_id: id.clone() })
            .unwrap()
            .job;
        assert_eq!(job.status, PostTurnGovernanceJobStatusV2::Succeeded);
        assert!(job.receipt.is_some());
    }
}

#[path = "sqlite_canonical_turn_scale_contract/workload.rs"]
mod workload;

#[path = "sqlite_canonical_turn_scale_contract/index_writes.rs"]
mod index_writes;

#[path = "sqlite_canonical_turn_scale_contract/query_cost.rs"]
mod query_cost;

#[cfg(feature = "sqlite-index")]
#[path = "sqlite_canonical_turn_scale_contract/legacy_archive.rs"]
mod legacy_archive;

#[path = "sqlite_canonical_turn_scale_contract/archive_stream.rs"]
mod archive_stream;

#[path = "sqlite_canonical_turn_scale_contract/cold_journal.rs"]
mod cold_journal;
