#![cfg(all(
    feature = "governance-model-client-reqwest",
    any(feature = "tls-ring", feature = "tls-aws-lc")
))]

#[path = "post_turn_learning_worker_contract/capacity.rs"]
mod capacity;
#[path = "post_turn_learning_worker_contract/responses.rs"]
mod responses;
mod support;

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

static ENV_LOCK: Mutex<()> = Mutex::new(());

struct EnvRestoreGuard {
    entries: Vec<(&'static str, Option<std::ffi::OsString>)>,
    _guard: MutexGuard<'static, ()>,
}

impl EnvRestoreGuard {
    fn acquire(keys: &[&'static str]) -> Self {
        let guard = ENV_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let entries = keys
            .iter()
            .map(|&key| (key, std::env::var_os(key)))
            .collect();
        Self {
            entries,
            _guard: guard,
        }
    }
}

impl Drop for EnvRestoreGuard {
    fn drop(&mut self) {
        for (key, old) in &self.entries {
            match old {
                Some(value) => std::env::set_var(key, value),
                None => std::env::remove_var(key),
            }
        }
    }
}

use bm_entry::{
    EntryAuthConfig, EntryGovernanceModelAuthMode, EntryGovernanceModelConfigUpdate,
    EntryGovernanceModelProtocol, EntryIdempotencyConfig, EntryIdentity, EntryRuntime,
    EntryRuntimeConfig, EntryScope, EntryTransportConfig, MemoryLearningAttachmentStatusRequest,
    MemoryLearningServiceStatusRequest,
};

fn service_report(runtime: &EntryRuntime) -> bm_entry::MemoryLearningServiceReport {
    let authority = runtime
        .learning_service_status_authority()
        .expect("service status authority");
    runtime
        .memory_learning_service_report(MemoryLearningServiceStatusRequest { authority })
        .expect("service status")
}

fn attachment_report(runtime: &EntryRuntime) -> bm_entry::MemoryLearningAttachmentReport {
    let authority = runtime
        .runtime()
        .learning_attachment_status_authority()
        .expect("attachment status authority");
    runtime
        .memory_learning_attachment_report(MemoryLearningAttachmentStatusRequest { authority })
        .expect("attachment status")
}
use bm_sdk::{
    CanonicalTurnDelta, ConversationScope, MemoryCapabilityPolicy, MemoryPrivacyPolicy,
    MemoryTurnDeliveryStatus, MemoryTurnFinalizeRequest, MemoryTurnProtocol, MemoryTurnSource,
    PostTurnGovernanceJobStatusV2, PressureLevel, RuntimeLifecycleModeInput, StoreBackendConfig,
    TranscriptInputMessage,
};

fn temp_store(label: &str) -> std::path::PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    std::env::temp_dir().join(format!("bm-entry-pl1c-{label}-{nanos}"))
}

fn runtime(path: &std::path::Path) -> EntryRuntime {
    EntryRuntime::open(runtime_config(path)).expect("entry runtime")
}

fn runtime_config(path: &std::path::Path) -> EntryRuntimeConfig {
    let profile = support::host_production_profile();
    EntryRuntimeConfig {
        identity: EntryIdentity {
            agent_id: "pl1c-agent".to_string(),
            owner_id: "owner-default".to_string(),
        },
        scope: EntryScope {
            conversation_id: None,
            channel: "external-ai".to_string(),
            chat_id: "chat-a".to_string(),
        },
        store: StoreBackendConfig::sqlite(path, profile)
            .expect("SQLite store")
            .with_fsync(false),
        transports: EntryTransportConfig::all_disabled(),
        auth: EntryAuthConfig::disabled_for_local(),
        idempotency: EntryIdempotencyConfig { max_keys: 32 },
        privacy: MemoryPrivacyPolicy::standard_private_boundary(),
        capability: MemoryCapabilityPolicy::strict_profile(),
    }
}

fn finalize_request(conversation_id: &str, turn_id: &str) -> MemoryTurnFinalizeRequest {
    MemoryTurnFinalizeRequest {
        turn: CanonicalTurnDelta {
            turn_id: turn_id.to_string(),
            conversation: ConversationScope {
                channel: "external-ai".to_string(),
                chat_id: "chat-a".to_string(),
                conversation_id: Some(conversation_id.to_string()),
            },
            subject: "agent:pl1c-agent".to_string(),
            delivery_status: MemoryTurnDeliveryStatus::Delivered,
            source: MemoryTurnSource {
                ingress: bm_sdk::IngressKind::User,
                channel: "external-ai".to_string(),
                provider: None,
                protocol: MemoryTurnProtocol::Native,
                endpoint: Some("/memory/v1/command".to_string()),
                model_alias: None,
                model_resolved: None,
                request_id: Some(format!("request-{turn_id}")),
                client_conversation_hint: Some(conversation_id.to_string()),
            },
            actor: None,
            input_messages: vec![TranscriptInputMessage::user("请记住我喜欢冷萃咖啡。")],
            assistant_messages: vec![bm_sdk::TranscriptAssistantMessage::complete(
                TranscriptInputMessage::assistant("记下了。"),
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

fn wait_for_job(runtime: &EntryRuntime, job_id: &str, expected: PostTurnGovernanceJobStatusV2) {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let status = runtime
            .runtime()
            .governance_job_status(bm_sdk::MemoryGovernanceJobStatusRequest {
                job_id: job_id.to_string(),
            })
            .expect("job status")
            .job
            .status;
        if status == expected {
            return;
        }
        assert!(Instant::now() < deadline, "timed out at status {status:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn wait_for_completed_job_reports(runtimes: &[&EntryRuntime], expected: u64) {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let completed = runtimes.iter().fold(0_u64, |total, runtime| {
            total.saturating_add(service_report(runtime).completed_jobs)
        });
        if completed >= expected {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "durable success was not reflected by the learning service report"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

struct FakeOpenAiServer {
    address: String,
    calls: Arc<AtomicUsize>,
    malformed_long_term_responses: Arc<AtomicUsize>,
    response_status: Arc<AtomicUsize>,
    learning: Arc<LearningModelObservations>,
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl FakeOpenAiServer {
    fn start() -> Self {
        Self::start_with_options(0, Duration::ZERO, false, false, false, None)
    }

    fn start_with_behavior(failures: usize, response_delay: Duration) -> Self {
        Self::start_with_options(failures, response_delay, false, false, false, None)
    }

    fn start_with_malformed_long_term_output() -> Self {
        Self::start_with_options(0, Duration::ZERO, true, false, false, None)
    }

    fn start_with_auth_rejection() -> Self {
        Self::start_with_options(0, Duration::ZERO, false, true, false, None)
    }

    fn start_with_permission_denial() -> Self {
        let server = Self::start_with_options(0, Duration::ZERO, false, false, false, None);
        server.response_status.store(403, Ordering::Release);
        server
    }

    fn start_with_learning() -> Self {
        Self::start_with_options(0, Duration::ZERO, false, false, true, None)
    }

    fn start_with_options(
        failures: usize,
        response_delay: Duration,
        malformed_long_term_output: bool,
        auth_rejected: bool,
        production_learning: bool,
        mut first_response_gate: Option<mpsc::Receiver<()>>,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind fake model");
        listener
            .set_nonblocking(true)
            .expect("nonblocking fake model");
        let address = listener.local_addr().expect("fake address").to_string();
        let calls = Arc::new(AtomicUsize::new(0));
        let malformed_long_term_responses = Arc::new(AtomicUsize::new(0));
        let response_status = Arc::new(AtomicUsize::new(if auth_rejected { 401 } else { 0 }));
        let learning = Arc::new(LearningModelObservations::default());
        let thread_learning = Arc::clone(&learning);
        let stop = Arc::new(AtomicBool::new(false));
        let thread_calls = Arc::clone(&calls);
        let thread_malformed_responses = Arc::clone(&malformed_long_term_responses);
        let thread_response_status = Arc::clone(&response_status);
        let thread_stop = Arc::clone(&stop);
        let mut failures_remaining = failures;
        let handle = std::thread::spawn(move || {
            while !thread_stop.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let body = read_http_body(&mut stream);
                        thread_calls.fetch_add(1, Ordering::SeqCst);
                        if let Some(gate) = first_response_gate.take() {
                            gate.recv_timeout(Duration::from_secs(4))
                                .expect("release fake response");
                        }
                        if response_delay != Duration::ZERO {
                            std::thread::sleep(response_delay);
                        }
                        let forced_status = thread_response_status.load(Ordering::Acquire);
                        if matches!(forced_status, 401 | 403) {
                            let reason = if forced_status == 401 {
                                "Unauthorized"
                            } else {
                                "Forbidden"
                            };
                            let response = format!(
                                "HTTP/1.1 {forced_status} {reason}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
                            );
                            stream
                                .write_all(response.as_bytes())
                                .expect("fake authorization rejection");
                            continue;
                        }
                        if failures_remaining > 0 {
                            failures_remaining -= 1;
                            let response = "HTTP/1.1 503 Service Unavailable\r\ncontent-length: 0\r\nconnection: close\r\n\r\n";
                            stream.write_all(response.as_bytes()).expect("fake failure");
                            continue;
                        }
                        let content = if production_learning {
                            pl3_model_response(&body, &thread_learning)
                        } else if body.contains("private garden") {
                            "null".to_string()
                        } else if malformed_long_term_output
                            && body.contains("You extract durable memory updates")
                        {
                            thread_malformed_responses.fetch_add(1, Ordering::SeqCst);
                            "not-json".to_string()
                        } else {
                            "[]".to_string()
                        };
                        let response_body = responses::native_reply(&body, &content)
                            .unwrap_or_else(|| {
                                serde_json::json!({
                                    "choices": [{
                                        "message": {"content": content},
                                        "finish_reason": "stop"
                                    }]
                                })
                            })
                            .to_string();
                        let response = format!(
                            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                            response_body.len(),
                            response_body
                        );
                        stream
                            .write_all(response.as_bytes())
                            .expect("fake response");
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(error) => panic!("fake model accept failed: {error}"),
                }
            }
        });
        Self {
            address,
            calls,
            malformed_long_term_responses,
            response_status,
            learning,
            stop,
            handle: Some(handle),
        }
    }

    fn endpoint(&self) -> String {
        format!("http://{}/v1", self.address)
    }

    fn allow_requests(&self) {
        self.response_status.store(0, Ordering::Release);
    }
}

fn configure_model(runtime: &EntryRuntime, fake: &FakeOpenAiServer) {
    configure_model_with_auth(
        runtime,
        fake,
        EntryGovernanceModelAuthMode::LocalUnauthenticated,
    );
}

fn configure_model_with_auth(
    runtime: &EntryRuntime,
    fake: &FakeOpenAiServer,
    auth_mode: EntryGovernanceModelAuthMode,
) {
    runtime
        .console_update_governance_model(EntryGovernanceModelConfigUpdate {
            enabled: true,
            protocol: EntryGovernanceModelProtocol::OpenAiCompatible,
            endpoint: fake.endpoint(),
            model: "fixture-memory-model".to_string(),
            auth_mode,
            request_timeout_ms: 5_000,
            max_input_tokens: 8_192,
            max_output_tokens: 512,
        })
        .expect("configure governance model");
}

impl Drop for FakeOpenAiServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(handle) = self.handle.take() {
            handle.join().expect("fake model thread");
        }
    }
}

fn read_http_body(stream: &mut TcpStream) -> String {
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .expect("read timeout");
    let mut bytes = Vec::new();
    let mut buffer = [0_u8; 4096];
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let count = match stream.read(&mut buffer) {
            Ok(count) => count,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                assert!(Instant::now() < deadline, "fake request read timed out");
                std::thread::sleep(Duration::from_millis(2));
                continue;
            }
            Err(error) => panic!("fake request read failed: {error}"),
        };
        if count == 0 {
            break;
        }
        bytes.extend_from_slice(&buffer[..count]);
        let Some(header_end) = bytes.windows(4).position(|window| window == b"\r\n\r\n") else {
            continue;
        };
        let headers = String::from_utf8_lossy(&bytes[..header_end]);
        let content_length = headers
            .lines()
            .find_map(|line| {
                line.to_ascii_lowercase()
                    .strip_prefix("content-length:")
                    .and_then(|value| value.trim().parse::<usize>().ok())
            })
            .unwrap_or(0);
        if bytes.len() >= header_end + 4 + content_length {
            return String::from_utf8_lossy(&bytes[header_end + 4..]).to_string();
        }
    }
    String::new()
}

#[test]
fn authentication_rejection_blocks_configuration_without_retrying() {
    let root = temp_store("auth-rejected");
    let runtime = runtime(&root);
    let fake = FakeOpenAiServer::start_with_auth_rejection();
    const CREDENTIAL_ENV: &str = "BM_TEST_PL2_AUTH_REJECTED_TOKEN";
    let _env_guard = EnvRestoreGuard::acquire(&[CREDENTIAL_ENV]);
    std::env::set_var(CREDENTIAL_ENV, "synthetic-secret-never-logged");
    configure_model_with_auth(
        &runtime,
        &fake,
        EntryGovernanceModelAuthMode::CredentialEnv {
            credential_env: CREDENTIAL_ENV.to_string(),
        },
    );
    let finalized = runtime
        .runtime()
        .finalize_turn(finalize_request("conversation-auth", "turn-auth"))
        .expect("queued finalize");
    let job_id = finalized.memory_consolidation.job_id.expect("job id");

    wait_for_job(
        &runtime,
        &job_id,
        PostTurnGovernanceJobStatusV2::BlockedConfiguration,
    );
    let job = runtime
        .runtime()
        .governance_job_status(bm_sdk::MemoryGovernanceJobStatusRequest {
            job_id: job_id.clone(),
        })
        .expect("auth rejected job status")
        .job;
    assert_eq!(
        job.blocking_reason.as_deref(),
        Some("governance_credential_rejected")
    );
    let block = job
        .execution_block_authority
        .as_ref()
        .expect("credential rejection must persist exact recovery authority");
    assert_eq!(
        block.typed_block_reason,
        bm_sdk::PostTurnGovernanceExecutionBlockReasonV1::CredentialRejected
    );
    assert_eq!(block.credential_generation, Some(1));
    assert!(block.credential_ref_safe_id.is_some());
    assert!(job.receipt.is_none());
    assert!(job.next_attempt_at.is_none());
    let report = service_report(&runtime);
    let attachment = attachment_report(&runtime);
    assert_eq!(report.blocked_jobs, 1);
    assert_eq!(report.retrying_jobs, 0);
    assert_eq!(attachment.state, "blocked");
    assert_eq!(attachment.last_job_id.as_deref(), Some(job_id.as_str()));
    let calls = fake.calls.load(Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(fake.calls.load(Ordering::SeqCst), calls);
    assert_eq!(service_report(&runtime).blocked_jobs, 1);
}

#[test]
fn provider_permission_change_resumes_only_the_exact_blocked_binding_generation() {
    let root = temp_store("permission-recovery");
    let runtime = runtime(&root);
    let fake = FakeOpenAiServer::start_with_permission_denial();
    configure_model(&runtime, &fake);
    let finalized = runtime
        .runtime()
        .finalize_turn(finalize_request(
            "conversation-permission-recovery",
            "turn-permission-recovery",
        ))
        .expect("queued finalize");
    let job_id = finalized.memory_consolidation.job_id.expect("job id");

    wait_for_job(
        &runtime,
        &job_id,
        PostTurnGovernanceJobStatusV2::BlockedPolicy,
    );
    let blocked = runtime
        .runtime()
        .governance_job_status(bm_sdk::MemoryGovernanceJobStatusRequest {
            job_id: job_id.clone(),
        })
        .expect("permission blocked status")
        .job;
    let block = blocked
        .execution_block_authority
        .as_ref()
        .expect("permission block authority");
    assert_eq!(
        block.typed_block_reason,
        bm_sdk::PostTurnGovernanceExecutionBlockReasonV1::ProviderPermissionDenied
    );
    assert_eq!(block.provider_permission_generation, Some(1));
    assert!(runtime
        .governance_provider_permission_changed(1, 1, "permission-operation-stale")
        .is_err());
    assert_eq!(
        runtime
            .runtime()
            .governance_job_status(bm_sdk::MemoryGovernanceJobStatusRequest {
                job_id: job_id.clone(),
            })
            .expect("still blocked")
            .job
            .status,
        PostTurnGovernanceJobStatusV2::BlockedPolicy
    );

    fake.allow_requests();
    runtime
        .governance_provider_permission_changed(1, 2, "permission-operation-2")
        .expect("advanced permission generation resumes exact job");
    wait_for_job(&runtime, &job_id, PostTurnGovernanceJobStatusV2::Succeeded);
    let succeeded = runtime
        .runtime()
        .governance_job_status(bm_sdk::MemoryGovernanceJobStatusRequest { job_id })
        .expect("permission recovered status")
        .job;
    assert_eq!(
        succeeded.last_provider_permission_recovery_generation,
        Some(2)
    );
    assert!(succeeded.receipt.is_some());
}

#[test]
fn missing_credential_has_zero_network_and_changed_generation_resumes_same_job() {
    let root = temp_store("credential-recovery");
    let runtime = runtime(&root);
    let fake = FakeOpenAiServer::start();
    const CREDENTIAL_ENV: &str = "BM_TEST_PL2_MISSING_TOKEN";
    const GENERATION_ENV: &str = "BM_TEST_PL2_MISSING_TOKEN_GENERATION";
    let _env_guard = EnvRestoreGuard::acquire(&[CREDENTIAL_ENV, GENERATION_ENV]);
    std::env::remove_var(CREDENTIAL_ENV);
    std::env::remove_var(GENERATION_ENV);
    configure_model_with_auth(
        &runtime,
        &fake,
        EntryGovernanceModelAuthMode::CredentialEnv {
            credential_env: CREDENTIAL_ENV.to_string(),
        },
    );
    let finalized = runtime
        .runtime()
        .finalize_turn(finalize_request(
            "conversation-credential-recovery",
            "turn-credential-recovery",
        ))
        .expect("queued finalize");
    let job_id = finalized.memory_consolidation.job_id.expect("job id");

    wait_for_job(
        &runtime,
        &job_id,
        PostTurnGovernanceJobStatusV2::BlockedConfiguration,
    );
    assert_eq!(fake.calls.load(Ordering::SeqCst), 0);
    let blocked = runtime
        .runtime()
        .governance_job_status(bm_sdk::MemoryGovernanceJobStatusRequest {
            job_id: job_id.clone(),
        })
        .expect("blocked status")
        .job;
    assert_eq!(
        blocked
            .execution_block_authority
            .as_ref()
            .map(|authority| authority.typed_block_reason),
        Some(bm_sdk::PostTurnGovernanceExecutionBlockReasonV1::CredentialMissing)
    );

    std::env::set_var(CREDENTIAL_ENV, "synthetic-recovered-secret");
    std::env::set_var(GENERATION_ENV, "1");
    runtime
        .governance_credential_changed(CREDENTIAL_ENV, 1, "credential-recovery-operation-1")
        .expect("credential generation resumes exact blocked job");
    wait_for_job(&runtime, &job_id, PostTurnGovernanceJobStatusV2::Succeeded);
    assert!(fake.calls.load(Ordering::SeqCst) >= 1);
    let succeeded = runtime
        .runtime()
        .governance_job_status(bm_sdk::MemoryGovernanceJobStatusRequest { job_id })
        .expect("succeeded status")
        .job;
    assert!(succeeded.receipt.is_some());
}

#[test]
fn learning_service_blocks_without_config_then_recovers_and_completes_the_same_job() {
    let root = temp_store("recover-config");
    let runtime = runtime(&root);
    let finalized = runtime
        .runtime()
        .finalize_turn(finalize_request("conversation-a", "turn-a"))
        .expect("queued finalize");
    let job_id = finalized.memory_consolidation.job_id.expect("job id");

    wait_for_job(
        &runtime,
        &job_id,
        PostTurnGovernanceJobStatusV2::BlockedConfiguration,
    );
    let report_deadline = Instant::now() + Duration::from_secs(2);
    let blocked_report = loop {
        let report = service_report(&runtime);
        if report.blocked_jobs > 0 {
            break report;
        }
        assert!(
            Instant::now() < report_deadline,
            "learning service report did not observe the durable blocked transition"
        );
        std::thread::sleep(Duration::from_millis(5));
    };
    std::thread::sleep(Duration::from_millis(200));
    let settled_report = service_report(&runtime);
    assert!(
        settled_report.cycles <= blocked_report.cycles.saturating_add(1),
        "an unchanged blocked job must not create a hot loop"
    );
    assert_eq!(settled_report.blocked_jobs, blocked_report.blocked_jobs);
    let fake = FakeOpenAiServer::start();
    configure_model(&runtime, &fake);

    wait_for_job(&runtime, &job_id, PostTurnGovernanceJobStatusV2::Succeeded);
    wait_for_completed_job_reports(&[&runtime], 1);
    let report = service_report(&runtime);
    let attachment = attachment_report(&runtime);
    assert_eq!(report.completed_jobs, 1);
    assert_eq!(attachment.last_job_id.as_deref(), Some(job_id.as_str()));
    assert!(fake.calls.load(Ordering::SeqCst) >= 1);
    runtime
        .shutdown_memory_learning_service(Instant::now() + Duration::from_secs(2))
        .expect("bounded shutdown");
    assert_eq!(service_report(&runtime).state, "stopped");
}

#[test]
fn transient_model_failure_uses_durable_backoff_before_retrying() {
    let root = temp_store("retry-backoff");
    let runtime = runtime(&root);
    let fake = FakeOpenAiServer::start_with_behavior(1, Duration::ZERO);
    configure_model(&runtime, &fake);
    let finalized = runtime
        .runtime()
        .finalize_turn(finalize_request("conversation-retry", "turn-retry"))
        .expect("queued finalize");
    let job_id = finalized.memory_consolidation.job_id.expect("job id");

    wait_for_job(
        &runtime,
        &job_id,
        PostTurnGovernanceJobStatusV2::RetryWaiting,
    );
    let calls_after_failure = fake.calls.load(Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(
        fake.calls.load(Ordering::SeqCst),
        calls_after_failure,
        "retry must respect the durable next_attempt_at deadline"
    );
    wait_for_job(&runtime, &job_id, PostTurnGovernanceJobStatusV2::Succeeded);
    assert!(fake.calls.load(Ordering::SeqCst) > calls_after_failure);
    assert_eq!(service_report(&runtime).retrying_jobs, 1);
}

#[test]
fn malformed_long_term_output_is_retryable_instead_of_false_success() {
    let root = temp_store("malformed-output");
    let runtime = runtime(&root);
    let fake = FakeOpenAiServer::start_with_malformed_long_term_output();
    configure_model(&runtime, &fake);
    let finalized = runtime
        .runtime()
        .finalize_turn(finalize_request("conversation-malformed", "turn-malformed"))
        .expect("queued finalize");
    let job_id = finalized.memory_consolidation.job_id.expect("job id");

    wait_for_job(
        &runtime,
        &job_id,
        PostTurnGovernanceJobStatusV2::RetryWaiting,
    );
    let job = runtime
        .runtime()
        .governance_job_status(bm_sdk::MemoryGovernanceJobStatusRequest { job_id })
        .expect("malformed output job status")
        .job;
    assert_eq!(
        job.last_error_class,
        Some(bm_sdk::PostTurnGovernanceErrorClassV2::MalformedModelOutput)
    );
    assert!(job.receipt.is_none());
    assert!(
        fake.malformed_long_term_responses.load(Ordering::SeqCst) > 0,
        "a real long-term extraction request must receive the malformed response"
    );
}

#[test]
fn two_entry_learning_services_share_one_backend_claim_and_one_terminal_receipt() {
    let root = temp_store("single-winner");
    let first = runtime(&root);
    let fake = FakeOpenAiServer::start();
    configure_model(&first, &fake);
    let second = runtime(&root);
    let finalized = first
        .runtime()
        .finalize_turn(finalize_request("conversation-race", "turn-race"))
        .expect("queued finalize");
    let job_id = finalized.memory_consolidation.job_id.expect("job id");

    wait_for_job(&first, &job_id, PostTurnGovernanceJobStatusV2::Succeeded);
    wait_for_completed_job_reports(&[&first, &second], 1);
    assert_eq!(
        service_report(&first)
            .completed_jobs
            .saturating_add(service_report(&second).completed_jobs),
        1,
        "backend CAS must leave only one learning service completion winner"
    );
    first
        .shutdown_memory_learning_service(Instant::now() + Duration::from_secs(2))
        .expect("first shutdown");
    second
        .shutdown_memory_learning_service(Instant::now() + Duration::from_secs(2))
        .expect("second shutdown");
    drop(first);
    drop(second);

    let reopened = runtime(&root);
    let status = reopened
        .runtime()
        .governance_job_status(bm_sdk::MemoryGovernanceJobStatusRequest { job_id })
        .expect("reopened status")
        .job;
    assert_eq!(status.status, PostTurnGovernanceJobStatusV2::Succeeded);
    assert!(status.receipt.is_some());
}

#[test]
fn disabling_provider_discards_inflight_result_and_reenable_only_runs_current_work() {
    let root = temp_store("provider-revoke");
    let runtime = runtime(&root);
    let (release, gate) = mpsc::channel();
    let fake =
        FakeOpenAiServer::start_with_options(0, Duration::ZERO, false, false, false, Some(gate));
    configure_model(&runtime, &fake);
    let first = runtime
        .runtime()
        .finalize_turn(finalize_request(
            "conversation-revoke",
            "turn-before-disable",
        ))
        .expect("finalize active turn")
        .memory_consolidation
        .job_id
        .expect("active job");
    let deadline = Instant::now() + Duration::from_secs(2);
    while fake.calls.load(Ordering::SeqCst) == 0 {
        assert!(Instant::now() < deadline, "model call did not start");
        std::thread::sleep(Duration::from_millis(5));
    }
    let queued = runtime
        .runtime()
        .finalize_turn(finalize_request(
            "conversation-still-queued",
            "turn-bound-but-queued",
        ))
        .expect("finalize queued turn before disable")
        .memory_consolidation
        .job_id
        .expect("queued old binding");
    runtime
        .console_update_governance_model(EntryGovernanceModelConfigUpdate {
            enabled: false,
            protocol: EntryGovernanceModelProtocol::OpenAiCompatible,
            endpoint: fake.endpoint(),
            model: "fixture-memory-model".to_string(),
            auth_mode: EntryGovernanceModelAuthMode::LocalUnauthenticated,
            request_timeout_ms: 5_000,
            max_input_tokens: 8_192,
            max_output_tokens: 512,
        })
        .expect("disable model while network is in flight");
    let second = runtime
        .runtime()
        .finalize_turn(finalize_request(
            "conversation-revoke",
            "turn-while-disabled",
        ))
        .expect("finalize while disabled")
        .memory_consolidation
        .job_id
        .expect("queued job");
    release.send(()).expect("return fake result after disable");
    wait_for_job(
        &runtime,
        &first,
        PostTurnGovernanceJobStatusV2::BlockedPolicy,
    );
    wait_for_job(
        &runtime,
        &queued,
        PostTurnGovernanceJobStatusV2::BlockedPolicy,
    );
    wait_for_job(
        &runtime,
        &second,
        PostTurnGovernanceJobStatusV2::BlockedConfiguration,
    );
    assert_eq!(fake.calls.load(Ordering::SeqCst), 1);

    configure_model(&runtime, &fake);
    wait_for_job(&runtime, &second, PostTurnGovernanceJobStatusV2::Succeeded);
    let revoked = runtime
        .runtime()
        .governance_job_status(bm_sdk::MemoryGovernanceJobStatusRequest { job_id: first })
        .expect("revoked status")
        .job;
    assert_eq!(revoked.status, PostTurnGovernanceJobStatusV2::BlockedPolicy);
    assert_eq!(
        revoked.blocking_reason.as_deref(),
        Some("governance_provider_authorization_revoked")
    );
    assert!(revoked.receipt.is_none());
}

#[test]
fn shutdown_during_model_call_prevents_post_shutdown_memory_completion() {
    let root = temp_store("shutdown");
    let runtime = runtime(&root);
    let fake = FakeOpenAiServer::start_with_behavior(0, Duration::from_secs(3));
    configure_model(&runtime, &fake);
    let finalized = runtime
        .runtime()
        .finalize_turn(finalize_request("conversation-stop", "turn-stop"))
        .expect("queued finalize");
    let job_id = finalized.memory_consolidation.job_id.expect("job id");
    let deadline = Instant::now() + Duration::from_secs(10);
    while fake.calls.load(Ordering::SeqCst) == 0 {
        assert!(Instant::now() < deadline, "model call did not start");
        std::thread::sleep(Duration::from_millis(10));
    }

    let shutdown_started = Instant::now();
    let shutdown =
        runtime.shutdown_memory_learning_service(Instant::now() + Duration::from_millis(100));
    assert!(
        shutdown.is_err(),
        "active call must honor the short deadline"
    );
    assert!(shutdown_started.elapsed() < Duration::from_secs(3));
    wait_for_job(
        &runtime,
        &job_id,
        PostTurnGovernanceJobStatusV2::RetryWaiting,
    );
    let status = runtime
        .runtime()
        .governance_job_status(bm_sdk::MemoryGovernanceJobStatusRequest { job_id })
        .expect("status after shutdown")
        .job;
    assert_eq!(status.status, PostTurnGovernanceJobStatusV2::RetryWaiting);
    assert!(status.receipt.is_none());
    runtime
        .shutdown_memory_learning_service(Instant::now() + Duration::from_secs(10))
        .expect("worker joins after in-flight response is fenced");
    assert_eq!(service_report(&runtime).state, "stopped");
}

const PL3_OBSERVATION: &str =
    "I consistently value honest uncertainty and repair grounded in evidence.";
const PL3_GROWTH: &str = "evidence-grounded candor before certainty";
const PL3_RELATIONSHIP: &str = "relationship:joint-review";
const PL3_RELATIONSHIP_OBSERVATION: &str =
    "When we review a decision together I count on you to tell me early when we are unsure.";
const PL3_RELATIONSHIP_GROWTH: &str = "early uncertainty signals in our review partnership";
const PL3_MATERIAL: &str = "Calculate a checksum and compare it with the authenticated expected checksum before accepting a file.";

#[derive(Default)]
struct LearningModelObservations {
    persona_calls: AtomicUsize,
    method_calls: AtomicUsize,
    saw_relationship_evidence: AtomicBool,
}

fn pl3_model_response(body: &str, learning: &LearningModelObservations) -> String {
    let wire: serde_json::Value = serde_json::from_str(body).unwrap();
    let messages = wire["messages"].as_array().unwrap();
    let system = messages
        .iter()
        .filter(|m| m["role"] == "system")
        .filter_map(|m| m["content"].as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let user = messages
        .iter()
        .filter(|m| m["role"] == "user")
        .filter_map(|m| m["content"].as_str())
        .collect::<Vec<_>>()
        .join("\n");
    if system.contains("persona interpretation") {
        learning.persona_calls.fetch_add(1, Ordering::SeqCst);
        let input: serde_json::Value = serde_json::from_str(&user).unwrap();
        let (scope, quote, value, posture) = if input["relationship_id"].is_string() {
            assert_eq!(input["relationship_id"], PL3_RELATIONSHIP);
            (
                "active_relationship",
                PL3_RELATIONSHIP_OBSERVATION,
                "",
                PL3_RELATIONSHIP_GROWTH,
            )
        } else {
            ("subject", PL3_OBSERVATION, PL3_GROWTH, "")
        };
        let observation = input["observations"]
            .as_array()
            .unwrap()
            .iter()
            .find(|observation| observation["text"] == quote)
            .unwrap();
        assert!(
            !user.contains(PL3_GROWTH) && !user.contains(PL3_RELATIONSHIP_GROWTH),
            "derived personality must not be relabelled as canonical observation"
        );
        serde_json::json!({
            "decision": "growth",
            "scope": scope,
            "priority_order": [],
            "value_orientation": value,
            "relationship_posture": posture,
            "supporting_observations": [{"message_id": observation["message_id"], "quote": quote}],
            "counter_observations": [],
        })
        .to_string()
    } else if system.contains("method learning extraction") {
        learning.method_calls.fetch_add(1, Ordering::SeqCst);
        assert!(user.contains(PL3_MATERIAL));
        assert!(
            !user.contains(PL3_GROWTH) && !user.contains(PL3_RELATIONSHIP_GROWTH),
            "method extraction cannot consume Soul private growth"
        );
        serde_json::json!([{"task_signature":"verify_file", "procedure":"1. Calculate the checksum.\n2. Compare with the authenticated expected checksum and reject mismatches.",
            "constraints":["Use an authenticated expected checksum."], "source_material_ids":["verified-material"]}]).to_string()
    } else if system.contains("compact private self-model") {
        assert!(user.contains(PL3_GROWTH));
        serde_json::json!({"continuity_anchor":"I preserve evidence-grounded candor before certainty.","value_orientation":PL3_GROWTH}).to_string()
    } else if system.contains("inward autonomy runtime") {
        if let Some((_, relationship)) = user.split_once("## Exact Relationship Evidence") {
            let evidence = relationship.split("Source ids").next().unwrap();
            if evidence.contains(PL3_RELATIONSHIP_GROWTH) {
                learning
                    .saw_relationship_evidence
                    .store(true, Ordering::SeqCst);
            }
        }
        "{}".into()
    } else if system.contains("private garden") {
        "null".into()
    } else {
        "[]".into()
    }
}

fn pl3_governor(
    runtime: &bm_sdk::MemoryRuntime,
    store: bm_sdk::MemoryStoreHandle,
) -> bm_sdk::MemoryRuntime {
    let mut scope = runtime.scoped_runtime().clone();
    scope.actor_subject_id = runtime
        .subject_registry()
        .system_governor()
        .unwrap()
        .subject_id
        .clone();
    bm_sdk::MemoryRuntime::builder()
        .identity(runtime.identity().clone())
        .scope(runtime.scope().clone())
        .store(store)
        .subject_registry(runtime.subject_registry().clone())
        .subject_relationship_graph(runtime.config().subject_relationship_graph.clone())
        .subject_id(runtime.subject_id())
        .scoped_runtime(scope)
        .build()
        .unwrap()
}

fn pl3_registry() -> bm_sdk::AgentToolRegistrySnapshot {
    bm_sdk::AgentToolRegistrySnapshot::compact(
        "service-learning-tools",
        "host",
        vec![bm_sdk::AgentToolDescriptor::compact(
            "verify_file",
            "Verify file",
            "checksum-schema",
        )],
        1,
    )
}

fn pl3_material_capability(
    runtime: &bm_sdk::MemoryRuntime,
    governor: &bm_sdk::MemoryRuntime,
) -> bm_sdk::MemoryProceduralSubmissionCapability {
    use bm_sdk::*;
    let registry = pl3_registry();
    runtime
        .upsert_agent_tool_registry(registry.clone())
        .unwrap();
    governor
        .upsert_agent_tool_registry(registry.clone())
        .unwrap();
    let registered = governor
        .control_procedural_producer(MemoryProceduralProducerControlRequest {
            operation_id: "register-service-material-producer".into(),
            expected_revision: None,
            state: ProceduralProducerStateV1::Active,
            spec: ProceduralProducerSpecV1 {
                binding_id: "service-material-producer".into(),
                scope: ProceduralProducerScopeV1 {
                    memory_space_id: runtime.memory_space_id().into(),
                    mounted_subject_id: runtime.subject_id().into(),
                    channel_id: runtime.scope().channel.clone(),
                    chat_id: runtime.scope().chat_id.clone(),
                },
                principal: ProceduralProducerPrincipalV1::LocalCapability {
                    capability_id: "service-material-observer".into(),
                },
                source_authority: ProceduralProducerSourceAuthorityV1::RuntimeObservation,
                claims: ProceduralProducerClaimsV1 {
                    method_learning_materials: true,
                    method_adoptions: false,
                    method_task_evaluations: false,
                    execution_facts: false,
                    method_declarations: false,
                    usage_feedback: false,
                    source_classifications: vec![ProceduralSourceSensitivity::NonPrivate],
                },
                tools: vec![ProceduralProducerToolV1 {
                    registry_ref: registry.registry_ref(),
                    tool_id: "verify_file".into(),
                    schema_fingerprint: "checksum-schema".into(),
                }],
                source_config_ref: "synthetic-local-service".into(),
                method_evaluators: vec![],
            },
        })
        .unwrap();
    governor
        .procedural_submission_capability(&registered.binding.revision_ref().unwrap())
        .unwrap()
}

fn pl3_projection(
    runtime: &bm_sdk::MemoryRuntime,
    turn: Option<&str>,
) -> bm_sdk::MemoryProjectionOutput {
    use bm_sdk::*;
    runtime
        .project(MemoryProjectionRequest {
            binding: turn.map_or(ProceduralProjectionBindingV1::Preview, |turn| {
                ProceduralProjectionBindingV1::Turn {
                    turn_id: turn.into(),
                }
            }),
            temporal_operation: MemoryRecallTemporalOperation::Current,
            user_query: "How do you approach uncertain claims? verify_file".into(),
            system_max_len: 12000,
            recent_messages_limit: 8,
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
            structured_query_facets: vec![],
            tool_registry_refs: vec![pl3_registry().registry_ref()],
        })
        .unwrap()
}

fn pl3_service_turn(
    runtime: &bm_sdk::MemoryRuntime,
    capability: &bm_sdk::MemoryProceduralSubmissionCapability,
    ordinal: usize,
) {
    use bm_sdk::*;
    let turn_id = format!("service-learning-turn-{ordinal}");
    let signed = pl3_projection(runtime, Some(&turn_id));
    let mut learning = PostTurnLearningInputV3::empty();
    learning.selection_receipt = Some(signed.report().selection_receipt().unwrap().clone());
    let observation = if runtime.scoped_runtime().relationship_scope.is_some() {
        PL3_RELATIONSHIP_OBSERVATION
    } else {
        PL3_OBSERVATION
    };
    let mut observations = vec![TranscriptInputMessage::user(observation)];
    if ordinal == 0 {
        observations.insert(0, TranscriptInputMessage::user(PL3_MATERIAL));
        learning.method_learning_inputs = vec![MethodLearningInputV1 {
            registry_ref: pl3_registry().registry_ref(),
            tool_id: "verify_file".into(),
            schema_fingerprint: "checksum-schema".into(),
            materials: vec![MethodLearningMaterialV1 {
                material_id: "verified-material".into(),
                purpose: MethodLearningMaterialPurposeV1::TaskConstraint,
                source: MethodLearningMaterialSourceV1::CanonicalInputMessage { input_index: 0 },
                text: PL3_MATERIAL.into(),
                sensitivity: ProceduralSourceSensitivity::NonPrivate,
                external_content: false,
            }],
        }];
    }
    let finalized = runtime
        .finalize_turn_with_procedural_evidence(
            capability,
            MemoryTurnFinalizeRequest {
                turn: CanonicalTurnDelta {
                    turn_id,
                    conversation: ConversationScope {
                        channel: runtime.scope().channel.clone(),
                        chat_id: runtime.scope().chat_id.clone(),
                        conversation_id: Some(runtime.scope().conversation_id_or_chat_id().into()),
                    },
                    subject: runtime.subject_id().into(),
                    delivery_status: MemoryTurnDeliveryStatus::Delivered,
                    source: MemoryTurnSource {
                        ingress: IngressKind::User,
                        channel: runtime.scope().channel.clone(),
                        provider: None,
                        protocol: MemoryTurnProtocol::Native,
                        endpoint: None,
                        model_alias: None,
                        model_resolved: None,
                        request_id: None,
                        client_conversation_hint: None,
                    },
                    actor: None,
                    input_messages: observations,
                    assistant_messages: vec![bm_sdk::TranscriptAssistantMessage::complete(
                        TranscriptInputMessage::assistant(
                            "I will distinguish uncertainty from evidence.",
                        ),
                    )],
                    tool_observations: vec![],
                    external_content_used: false,
                    candidate_ids: vec![],
                },
                learning,
                pressure: PressureLevel::Normal,
                mode_input: RuntimeLifecycleModeInput::default(),
            },
        )
        .unwrap();
    let job_id = finalized.memory_consolidation.job_id.unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let job = runtime
            .governance_job_status(MemoryGovernanceJobStatusRequest {
                job_id: job_id.clone(),
            })
            .unwrap()
            .job;
        if job.status == PostTurnGovernanceJobStatusV2::Succeeded {
            assert!(job.receipt.is_some());
            break;
        }
        assert!(
            Instant::now() < deadline,
            "official service stalled: {job:?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn assert_pl3_service_result(
    runtime: &bm_sdk::MemoryRuntime,
    other: &bm_sdk::MemoryRuntime,
    fake: &FakeOpenAiServer,
) {
    use bm_sdk::*;
    let query = MemoryMethodTrialRequest {
        tool: ProceduralProducerToolV1 {
            registry_ref: pl3_registry().registry_ref(),
            tool_id: "verify_file".into(),
            schema_fingerprint: "checksum-schema".into(),
        },
        max_candidates: 4,
    };
    let learned = runtime.discover_method_trials(query.clone()).unwrap();
    assert!(
        !learned.candidates.is_empty(),
        "official service never persisted extracted method"
    );
    assert!(learned
        .candidates
        .iter()
        .all(|value| value.status == AgentToolExperienceStatus::Candidate));
    assert!(learned.candidates[0]
        .procedure
        .contains("reject mismatches"));
    assert!(
        other
            .discover_method_trials(query)
            .unwrap()
            .candidates
            .is_empty(),
        "another subject read the method candidate"
    );
    let projected = pl3_projection(runtime, None);
    assert!(projected
        .provider_payload()
        .system_memory_block()
        .contains(PL3_GROWTH));
    assert!(
        !projected
            .provider_payload()
            .system_memory_block()
            .contains(&learned.candidates[0].procedure),
        "unadopted method was prematurely delivered"
    );
    let other_projection = pl3_projection(other, None);
    let other_prompt = other_projection.provider_payload().system_memory_block();
    assert!(!other_prompt.contains(PL3_GROWTH));
    let safe = runtime
        .read_subject_soul(SubjectSoulReadRequestV1 {
            target_subject_id: runtime.subject_id().into(),
            selector: SubjectSoulReadSelectorV1::Current,
            view: SubjectSoulReadViewV1::OperatorSafe,
        })
        .unwrap();
    let operator_view = serde_json::to_string(&safe).unwrap();
    assert!(!operator_view.contains(PL3_GROWTH));
    for output in [
        projected.provider_payload().system_memory_block(),
        other_prompt,
        &operator_view,
    ] {
        assert!(!output.contains(PL3_RELATIONSHIP_GROWTH));
    }
    assert!(fake.learning.persona_calls.load(Ordering::SeqCst) >= 4);
    assert!(fake.learning.method_calls.load(Ordering::SeqCst) > 0);
}

fn pl3_other_subject(
    runtime: &bm_sdk::MemoryRuntime,
    store: bm_sdk::MemoryStoreHandle,
) -> Arc<bm_sdk::MemoryRuntime> {
    use bm_sdk::*;
    let registry = runtime.subject_registry().clone();
    registry
        .active_ref(&default_agent_subject_id("service-other"))
        .expect("registered peer");
    let other = Arc::new(
        MemoryRuntime::builder()
            .identity(MemoryIdentity::new("service-other", &runtime.identity().owner_id).unwrap())
            .scope(MemoryScope::new(runtime.scope().channel.clone(), "other-service-chat").unwrap())
            .store(store)
            .subject_registry(registry)
            .build()
            .unwrap(),
    );
    other.upsert_agent_tool_registry(pl3_registry()).unwrap();
    other
}

#[test]
fn entry_official_service_learns_methods_and_persona_from_canonical_sources() {
    use bm_sdk::*;
    let root = temp_store("pl3-entry-consumer");
    let config = runtime_config(&root);
    let fake = FakeOpenAiServer::start_with_learning();
    let store = MemoryStoreHandle::open(config.store.clone()).unwrap();
    let owner = &config.identity.owner_id;
    let agent = &config.identity.agent_id;
    let mut registry = SubjectRegistry::single_agent_default(owner, agent).unwrap();
    registry
        .upsert_subject(SubjectDescriptor::agent_persona(
            default_agent_subject_id("service-other"),
            "Other subject",
        ))
        .unwrap();
    store.initialize_subject_registry(registry.clone()).unwrap();

    // Explicit relationship on the existing runtime, scoped to this exact
    // human, subject, channel and conversation. The chat locator alone is not a grant.
    let human = primary_human_subject_id(owner);
    let mounted = default_agent_subject_id(agent);
    let mut graph =
        SubjectRelationshipGraph::single_agent_default_for_subject(&registry, &mounted).unwrap();
    for edge in &mut graph.edges {
        if (edge.from_subject_id == human && edge.to_subject_id == mounted)
            || (edge.from_subject_id == mounted && edge.to_subject_id == human)
        {
            edge.relationship_id = Some(PL3_RELATIONSHIP.into());
        }
    }
    let scope = MemoryScope::new(&config.scope.channel, &config.scope.chat_id).unwrap();
    let relationship = serde_json::from_value(serde_json::json!({
        "relationship_id": PL3_RELATIONSHIP,
        "channel": scope.channel,
        "conversation_id": scope.conversation_id_or_chat_id(),
    }))
    .unwrap();
    let subject = Arc::new(
        MemoryRuntime::builder()
            .identity(MemoryIdentity::new(agent, owner).unwrap())
            .scope(scope)
            .subject_registry(registry)
            .subject_relationship_graph(graph)
            .scoped_runtime(
                SubjectScopedRuntime::single_agent_default(owner, agent, Some(relationship))
                    .unwrap(),
            )
            .store(store.clone())
            .build()
            .unwrap(),
    );
    let governor = pl3_governor(&subject, store.clone());
    let capability = pl3_material_capability(&subject, &governor);
    let (service, _attachment) = start_pl3_service(&subject, &governor, &fake);
    for ordinal in 0..4 {
        pl3_service_turn(&subject, &capability, ordinal);
    }
    service
        .shutdown(Instant::now() + Duration::from_secs(2))
        .unwrap();
    assert_eq!(fake.learning.persona_calls.load(Ordering::SeqCst), 4);
    assert!(fake
        .learning
        .saw_relationship_evidence
        .swap(false, Ordering::SeqCst));
    let before = pl3_projection(&subject, None);
    let prompt = before.provider_payload().system_memory_block();
    assert!(!prompt.contains(PL3_RELATIONSHIP_GROWTH));
    assert!(!prompt.contains(PL3_GROWTH));

    let entry = EntryRuntime::open(config).unwrap();
    assert!(entry
        .runtime()
        .scoped_runtime()
        .relationship_scope
        .is_none());
    assert_eq!(entry.runtime().subject_id(), subject.subject_id());
    assert_eq!(entry.runtime().scope(), subject.scope());
    configure_model(&entry, &fake);
    entry
        .runtime()
        .upsert_agent_tool_registry(pl3_registry())
        .unwrap();
    for ordinal in 4..8 {
        pl3_service_turn(entry.runtime(), &capability, ordinal);
    }
    entry
        .shutdown_memory_learning_service(Instant::now() + Duration::from_secs(2))
        .unwrap();
    assert_eq!(fake.learning.persona_calls.load(Ordering::SeqCst), 8);
    assert!(!fake
        .learning
        .saw_relationship_evidence
        .load(Ordering::SeqCst));
    let other = pl3_other_subject(entry.runtime(), store);
    assert_pl3_service_result(entry.runtime(), &other, &fake);
}

fn start_pl3_service(
    runtime: &Arc<bm_sdk::MemoryRuntime>,
    governor: &bm_sdk::MemoryRuntime,
    fake: &FakeOpenAiServer,
) -> (
    bm_entry::MemoryLearningService,
    bm_entry::MemoryLearningAttachment,
) {
    use bm_entry::*;
    struct Binding(String);
    impl GovernanceBindingSource for Binding {
        fn current_binding(&self) -> bm_sdk::Result<Option<GovernanceProviderBinding>> {
            Ok(Some(GovernanceProviderBinding {
                spec: bm_sdk::GovernanceBindingSpecV1 {
                    source_owner_id: "pl3-host".into(),
                    source_config_id: "single-provider".into(),
                    source_revision: 1,
                    protocol: EntryGovernanceModelProtocol::OpenAiCompatible,
                    endpoint: self.0.clone(),
                    model_id: "synthetic".into(),
                    credential_reference: None,
                    request_timeout_ms: 5000,
                    max_input_tokens: 8192,
                    max_output_tokens: 2048,
                    provider_permission_generation: 1,
                },
            }))
        }

        fn with_current_binding(
            &self,
            operation: &mut dyn FnMut(Option<GovernanceProviderBinding>) -> bm_sdk::Result<()>,
        ) -> bm_sdk::Result<()> {
            operation(self.current_binding()?)
        }
    }
    struct NoSecret;
    impl GovernanceCredentialResolver for NoSecret {
        fn resolve(
            &self,
            _: &GovernanceCredentialRequest,
        ) -> bm_sdk::Result<ResolvedGovernanceCredential> {
            panic!("loopback needs no credentials")
        }
    }
    MemoryLearningService::builder(runtime.clone())
        .control_authorities(governor.learning_service_control_authorities().unwrap())
        .binding_source(Arc::new(Binding(fake.endpoint())))
        .credential_resolver(Arc::new(NoSecret))
        .start()
        .unwrap()
}

#[test]
fn attached_official_service_learns_on_existing_multi_subject_runtime() {
    use bm_sdk::*;
    let fake = FakeOpenAiServer::start_with_learning();
    let store = MemoryStoreHandle::open(
        StoreBackendConfig::in_memory(support::host_production_profile()).unwrap(),
    )
    .unwrap();
    let mut registry =
        SubjectRegistry::single_agent_default("service-owner", "service-agent").unwrap();
    registry
        .upsert_subject(SubjectDescriptor::agent_persona(
            default_agent_subject_id("service-other"),
            "Other subject",
        ))
        .unwrap();
    let runtime = Arc::new(
        MemoryRuntime::builder()
            .identity(MemoryIdentity::new("service-agent", "service-owner").unwrap())
            .scope(MemoryScope::new("desktop.embedded", "service-chat").unwrap())
            .store(store.clone())
            .subject_registry(registry)
            .scoped_runtime(
                SubjectScopedRuntime::single_agent_default("service-owner", "service-agent", None)
                    .unwrap(),
            )
            .build()
            .unwrap(),
    );
    let other = pl3_other_subject(&runtime, store.clone());
    let governor = pl3_governor(&runtime, store.clone());
    let other_governor = pl3_governor(&other, store);
    let capability = pl3_material_capability(&runtime, &governor);
    let (service, _attachment) = start_pl3_service(&runtime, &governor, &fake);
    let _other_attachment = service
        .attach_runtime(
            other.clone(),
            other_governor
                .learning_service_control_authorities()
                .unwrap(),
        )
        .unwrap();
    for ordinal in 0..4 {
        pl3_service_turn(&runtime, &capability, ordinal);
    }
    assert_pl3_service_result(&runtime, &other, &fake);
    service
        .shutdown(Instant::now() + Duration::from_secs(2))
        .unwrap();
}

#[test]
fn peer_entry_runtime_picks_up_model_switch_and_disable_without_stamping_stale_binding() {
    let root = temp_store("peer-entry-binding-sync");
    let profile = support::host_production_profile();
    let open_chat = |chat_id: &str| {
        EntryRuntime::open(EntryRuntimeConfig {
            identity: EntryIdentity {
                agent_id: "pl1c-agent".to_string(),
                owner_id: "owner-default".to_string(),
            },
            scope: EntryScope {
                conversation_id: None,
                channel: "external-ai".to_string(),
                chat_id: chat_id.to_string(),
            },
            store: StoreBackendConfig::sqlite(&root, profile)
                .expect("SQLite store")
                .with_fsync(false),
            transports: EntryTransportConfig::all_disabled(),
            auth: EntryAuthConfig::disabled_for_local(),
            idempotency: EntryIdempotencyConfig { max_keys: 32 },
            privacy: MemoryPrivacyPolicy::standard_private_boundary(),
            capability: MemoryCapabilityPolicy::strict_profile(),
        })
        .expect("peer entry runtime")
    };
    let runtime_a = open_chat("chat-a");
    let runtime_b = open_chat("chat-b");
    let fake = FakeOpenAiServer::start();

    configure_model(&runtime_a, &fake);
    runtime_a
        .console_update_governance_model(EntryGovernanceModelConfigUpdate {
            enabled: true,
            protocol: EntryGovernanceModelProtocol::OpenAiCompatible,
            endpoint: fake.endpoint(),
            model: "fixture-memory-model-v2".to_string(),
            auth_mode: EntryGovernanceModelAuthMode::LocalUnauthenticated,
            request_timeout_ms: 5_000,
            max_input_tokens: 8_192,
            max_output_tokens: 512,
        })
        .expect("switch governance model on runtime A");

    let mut req_b = finalize_request("conv-b-rev2", "turn-b-rev2");
    req_b.turn.conversation.chat_id = "chat-b".to_string();
    let job_rev2 = runtime_b
        .runtime()
        .finalize_turn(req_b)
        .expect("finalize turn on peer runtime B")
        .memory_consolidation
        .job_id
        .expect("job id");
    wait_for_job(
        &runtime_b,
        &job_rev2,
        PostTurnGovernanceJobStatusV2::Succeeded,
    );

    runtime_a
        .console_update_governance_model(EntryGovernanceModelConfigUpdate {
            enabled: false,
            protocol: EntryGovernanceModelProtocol::OpenAiCompatible,
            endpoint: fake.endpoint(),
            model: "fixture-memory-model-v2".to_string(),
            auth_mode: EntryGovernanceModelAuthMode::LocalUnauthenticated,
            request_timeout_ms: 5_000,
            max_input_tokens: 8_192,
            max_output_tokens: 512,
        })
        .expect("disable governance model on runtime A");

    let mut req_disabled = finalize_request("conv-b-disabled", "turn-b-disabled");
    req_disabled.turn.conversation.chat_id = "chat-b".to_string();
    let job_disabled = runtime_b
        .runtime()
        .finalize_turn(req_disabled)
        .expect("finalize turn while disabled")
        .memory_consolidation
        .job_id
        .expect("disabled job id");
    let snapshot = runtime_b
        .runtime()
        .governance_job_status(bm_sdk::MemoryGovernanceJobStatusRequest {
            job_id: job_disabled.clone(),
        })
        .expect("status")
        .job;
    assert_eq!(
        snapshot.execution_binding,
        bm_sdk::PostTurnGovernanceExecutionBindingV1::Unbound,
        "peer runtime must not stamp stale binding revision after provider is disabled"
    );
    wait_for_job(
        &runtime_b,
        &job_disabled,
        PostTurnGovernanceJobStatusV2::BlockedConfiguration,
    );
    configure_model(&runtime_a, &fake);
    let mut req_reenabled = finalize_request("conv-b-reenabled", "turn-b-reenabled");
    req_reenabled.turn.conversation.chat_id = "chat-b".to_string();
    let job_reenabled = runtime_b
        .runtime()
        .finalize_turn(req_reenabled)
        .expect("finalize turn after re-enable")
        .memory_consolidation
        .job_id
        .expect("reenabled job id");
    wait_for_job(
        &runtime_b,
        &job_disabled,
        PostTurnGovernanceJobStatusV2::Succeeded,
    );
    wait_for_job(
        &runtime_b,
        &job_reenabled,
        PostTurnGovernanceJobStatusV2::Succeeded,
    );

    runtime_a
        .shutdown_memory_learning_service(Instant::now() + Duration::from_secs(2))
        .expect("shutdown A");
    runtime_b
        .shutdown_memory_learning_service(Instant::now() + Duration::from_secs(2))
        .expect("shutdown B");
}

#[test]
fn subject_wide_learning_service_recovers_cross_channel_credential_and_permission_blocks() {
    use bm_entry::{
        GovernanceBindingSource, GovernanceCredentialRequest, GovernanceCredentialResolver,
        GovernanceProviderBinding, MemoryLearningService, ResolvedGovernanceCredential,
    };
    use bm_sdk::*;

    struct DynamicBinding {
        endpoint: String,
    }
    impl GovernanceBindingSource for DynamicBinding {
        fn current_binding(&self) -> bm_sdk::Result<Option<GovernanceProviderBinding>> {
            Ok(Some(GovernanceProviderBinding {
                spec: bm_sdk::GovernanceBindingSpecV1 {
                    source_owner_id: "cross-channel-fixture".into(),
                    source_config_id: "cross-cfg".into(),
                    source_revision: 1,
                    protocol: EntryGovernanceModelProtocol::OpenAiCompatible,
                    endpoint: self.endpoint.clone(),
                    model_id: "fixture-memory-model".into(),
                    credential_reference: Some("SYNTH_CROSS_CRED".into()),
                    request_timeout_ms: 5_000,
                    max_input_tokens: 8_192,
                    max_output_tokens: 512,
                    provider_permission_generation: 1,
                },
            }))
        }
        fn with_current_binding(
            &self,
            operation: &mut dyn FnMut(Option<GovernanceProviderBinding>) -> bm_sdk::Result<()>,
        ) -> bm_sdk::Result<()> {
            operation(self.current_binding()?)
        }
    }

    struct ToggleCredential(AtomicBool);
    impl GovernanceCredentialResolver for ToggleCredential {
        fn resolve(
            &self,
            req: &GovernanceCredentialRequest,
        ) -> bm_sdk::Result<ResolvedGovernanceCredential> {
            if self.0.load(Ordering::Acquire) {
                ResolvedGovernanceCredential::bearer(
                    req.credential_reference_safe_id.clone(),
                    1,
                    "synthetic-secret",
                )
            } else {
                Err(bm_sdk::Error::config(
                    "governance_credential_missing",
                    "synthetic credential missing",
                ))
            }
        }
    }

    let fake = FakeOpenAiServer::start_with_permission_denial();
    let store = MemoryStoreHandle::open(
        StoreBackendConfig::in_memory(support::host_production_profile()).unwrap(),
    )
    .unwrap();
    let build_channel = |channel: &str, chat: &str| {
        Arc::new(
            MemoryRuntime::builder()
                .identity(MemoryIdentity::new("pl1c-agent", "owner-default").unwrap())
                .scope(MemoryScope::new(channel, chat).unwrap())
                .store(store.clone())
                .build()
                .unwrap(),
        )
    };
    let cli_rt = build_channel("cli", "chat-cli");
    let web_rt = build_channel("web", "chat-web");
    let governor = pl3_governor(&cli_rt, store);

    let binding_source = Arc::new(DynamicBinding {
        endpoint: fake.endpoint(),
    });
    let cred_resolver = Arc::new(ToggleCredential(AtomicBool::new(false)));
    let (service, _attachment) = MemoryLearningService::builder(cli_rt.clone())
        .subject_wide(true)
        .control_authorities(governor.learning_service_control_authorities().unwrap())
        .binding_source(binding_source.clone())
        .credential_resolver(cred_resolver.clone())
        .start()
        .expect("start subject-wide learning service");

    let mut cross_turn = finalize_request("conv-web-cross", "turn-web-cross");
    cross_turn.turn.conversation.channel = "web".into();
    cross_turn.turn.conversation.chat_id = "chat-web".into();
    cross_turn.turn.source.channel = "web".into();
    let cross_job_id = web_rt
        .finalize_turn(cross_turn)
        .expect("finalize cross-channel turn")
        .memory_consolidation
        .job_id
        .expect("cross-channel job id");

    let wait_sdk_job = |expected: PostTurnGovernanceJobStatusV2| {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let status = web_rt
                .governance_job_status(MemoryGovernanceJobStatusRequest {
                    job_id: cross_job_id.clone(),
                })
                .expect("cross job status")
                .job
                .status;
            if status == expected {
                return;
            }
            assert!(Instant::now() < deadline, "timed out at status {status:?}");
            std::thread::sleep(Duration::from_millis(20));
        }
    };

    wait_sdk_job(PostTurnGovernanceJobStatusV2::BlockedConfiguration);

    cred_resolver.0.store(true, Ordering::Release);
    service
        .credential_changed("SYNTH_CROSS_CRED", 1, "op-cross-cred-recover")
        .expect("subject-wide credential recovery");

    // Server returns HTTP 403 -> job moves from credential block to BlockedPolicy (ProviderPermissionDenied).
    wait_sdk_job(PostTurnGovernanceJobStatusV2::BlockedPolicy);

    fake.allow_requests();
    service
        .provider_permission_changed("cross-cfg", 1, 2, "op-cross-perm-recover")
        .expect("subject-wide provider permission recovery");

    wait_sdk_job(PostTurnGovernanceJobStatusV2::Succeeded);

    service
        .shutdown(Instant::now() + Duration::from_secs(2))
        .expect("shutdown service");
}

#[test]
fn dropping_last_service_handle_during_slow_http_releases_sqlite_lease_for_immediate_reclaim() {
    use bm_entry::{
        GovernanceBindingSource, GovernanceCredentialRequest, GovernanceCredentialResolver,
        GovernanceProviderBinding, MemoryLearningService, MemoryLearningWorkerLimits,
        ResolvedGovernanceCredential,
    };
    use bm_sdk::{
        MemoryGovernanceJobStatusRequest, MemoryIdentity, MemoryRuntime, MemoryScope,
        MemoryStoreHandle,
    };

    struct FixedBinding(GovernanceProviderBinding);
    impl GovernanceBindingSource for FixedBinding {
        fn current_binding(&self) -> bm_sdk::Result<Option<GovernanceProviderBinding>> {
            Ok(Some(self.0.clone()))
        }

        fn with_current_binding(
            &self,
            operation: &mut dyn FnMut(Option<GovernanceProviderBinding>) -> bm_sdk::Result<()>,
        ) -> bm_sdk::Result<()> {
            operation(Some(self.0.clone()))
        }
    }

    struct UnusedCred;
    impl GovernanceCredentialResolver for UnusedCred {
        fn resolve(
            &self,
            _: &GovernanceCredentialRequest,
        ) -> bm_sdk::Result<ResolvedGovernanceCredential> {
            Err(bm_sdk::Error::config("unused", "no credential needed"))
        }
    }

    let root = temp_store("drop-lease-release");
    let sqlite_path = root.join("store.sqlite");
    std::fs::create_dir_all(&root).expect("temp dir");
    let store = MemoryStoreHandle::open(
        StoreBackendConfig::sqlite(sqlite_path, support::host_production_profile())
            .expect("sqlite config"),
    )
    .expect("sqlite store");
    let rt1 = Arc::new(
        MemoryRuntime::builder()
            .identity(MemoryIdentity::new("drop-lease-agent", "owner-default").unwrap())
            .scope(MemoryScope::new("cli", "chat-drop-lease").unwrap())
            .store(store.clone())
            .build()
            .unwrap(),
    );
    let governor = pl3_governor(&rt1, store.clone());
    let (gate_tx, gate_rx) = mpsc::channel();
    let server =
        FakeOpenAiServer::start_with_options(0, Duration::ZERO, false, false, false, Some(gate_rx));
    let binding = GovernanceProviderBinding {
        spec: bm_sdk::GovernanceBindingSpecV1 {
            source_owner_id: "owner-default".into(),
            source_config_id: "drop-lease-cfg".into(),
            source_revision: 1,
            protocol: EntryGovernanceModelProtocol::OpenAiCompatible,
            endpoint: server.endpoint(),
            model_id: "synthetic-drop-lease".into(),
            credential_reference: None,
            request_timeout_ms: 10_000,
            max_input_tokens: 4_096,
            max_output_tokens: 1_024,
            provider_permission_generation: 1,
        },
    };

    let (service1, _att1) = MemoryLearningService::builder(rt1.clone())
        .control_authorities(governor.learning_service_control_authorities().unwrap())
        .binding_source(Arc::new(FixedBinding(binding.clone())))
        .credential_resolver(Arc::new(UnusedCred))
        .worker_limits(MemoryLearningWorkerLimits {
            lease_duration_secs: 120,
            ..MemoryLearningWorkerLimits::default()
        })
        .start()
        .expect("start slow service");

    let mut req = finalize_request("conv-drop-lease", "turn-drop-lease");
    req.turn.subject = rt1.subject_id().to_string();
    req.turn.conversation.channel = "cli".into();
    req.turn.conversation.chat_id = "chat-drop-lease".into();
    req.turn.source.channel = "cli".into();
    let job_id = rt1
        .finalize_turn(req)
        .expect("finalize turn")
        .memory_consolidation
        .job_id
        .expect("job id");

    let wait_start = Instant::now();
    while server.calls.load(Ordering::SeqCst) == 0 {
        assert!(
            wait_start.elapsed() < Duration::from_secs(5),
            "slow model call did not start"
        );
        std::thread::sleep(Duration::from_millis(15));
    }

    // Drop the last service handle while HTTP is blocked on the gate (without calling shutdown()).
    let drop_started = Instant::now();
    drop(service1);
    assert!(
        drop_started.elapsed() < Duration::from_secs(2),
        "Drop must bound wait (~500ms) instead of hanging on slow HTTP"
    );

    let after_drop = rt1
        .governance_job_status(MemoryGovernanceJobStatusRequest {
            job_id: job_id.clone(),
        })
        .expect("status right after drop")
        .job;
    assert_eq!(
        after_drop.status,
        PostTurnGovernanceJobStatusV2::Pending,
        "Drop timeout must release the 120s SQLite lease back to Pending"
    );
    assert!(after_drop.lease_owner.is_none());
    assert_eq!(after_drop.attempt_count, 0);

    // Unblock the fake server so it can serve the replacement service; the old detached
    // worker will hit the stop fence and fail CAS without touching the released job.
    let _ = gate_tx.send(());

    // A fresh service with the same configured provider binding must reclaim and finish
    // immediately without waiting 120s for lease expiry.
    let rt2 = Arc::new(
        MemoryRuntime::builder()
            .identity(MemoryIdentity::new("drop-lease-agent", "owner-default").unwrap())
            .scope(MemoryScope::new("cli", "chat-drop-lease").unwrap())
            .store(store.clone())
            .build()
            .unwrap(),
    );
    let governor2 = pl3_governor(&rt2, store);
    let (service2, _att2) = MemoryLearningService::builder(rt2.clone())
        .control_authorities(governor2.learning_service_control_authorities().unwrap())
        .binding_source(Arc::new(FixedBinding(binding)))
        .credential_resolver(Arc::new(UnusedCred))
        .start()
        .expect("start replacement service");

    let reclaim_deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let status = rt2
            .governance_job_status(MemoryGovernanceJobStatusRequest {
                job_id: job_id.clone(),
            })
            .expect("reclaimed status")
            .job
            .status;
        if status == PostTurnGovernanceJobStatusV2::Succeeded {
            break;
        }
        assert!(
            Instant::now() < reclaim_deadline,
            "replacement service did not reclaim released lease promptly; status={status:?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    service2
        .shutdown(Instant::now() + Duration::from_secs(2))
        .expect("shutdown replacement service");
    let _ = std::fs::remove_dir_all(&root);
}
