use super::*;

pub(super) fn native_reply(body: &str, content: &str) -> Option<serde_json::Value> {
    let request = serde_json::from_str::<serde_json::Value>(body).ok()?;
    request.get("input")?;
    let status = request.get("model")?.as_str()?.strip_prefix("responses-")?;
    Some(serde_json::json!({"status":status,"output_text":content}))
}

#[test]
fn responses_worker_only_settles_completed_structured_output() {
    use PostTurnGovernanceJobStatusV2::{RetryWaiting, Succeeded};
    for (status, expected) in [
        ("completed", Succeeded),
        ("incomplete", RetryWaiting),
        ("failed", RetryWaiting),
    ] {
        let root = temp_store(status);
        let fake = FakeOpenAiServer::start();
        std::fs::create_dir_all(&root).unwrap();
        let runtime = runtime(&root.join("memory.sqlite"));
        runtime
            .console_update_governance_model(EntryGovernanceModelConfigUpdate {
                enabled: true,
                protocol: EntryGovernanceModelProtocol::OpenAiResponses,
                endpoint: fake.endpoint(),
                model: format!("responses-{status}"),
                auth_mode: EntryGovernanceModelAuthMode::LocalUnauthenticated,
                request_timeout_ms: 5000,
                max_input_tokens: 8192,
                max_output_tokens: 512,
            })
            .unwrap();
        let result = runtime
            .runtime()
            .finalize_turn(finalize_request("responses-worker", "responses-turn"))
            .unwrap();
        let job_id = result.memory_consolidation.job_id.unwrap();
        wait_for_job(&runtime, &job_id, expected);
        let job = runtime
            .runtime()
            .governance_job_status(bm_sdk::MemoryGovernanceJobStatusRequest { job_id })
            .unwrap()
            .job;
        assert!(fake.calls.load(Ordering::SeqCst) > 0);
        assert_eq!(
            job.receipt.is_some(),
            status == "completed",
            "{status}: {job:?}"
        );
        if status == "incomplete" {
            assert_eq!(
                job.last_error_class,
                Some(bm_sdk::PostTurnGovernanceErrorClassV2::MalformedModelOutput)
            );
        }
        drop(runtime);
        drop(fake);
        std::fs::remove_dir_all(root).unwrap();
    }
}
