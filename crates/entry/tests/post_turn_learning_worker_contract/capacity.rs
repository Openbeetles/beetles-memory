use super::*;
use bm_entry::{
    EntryRuntimeFactory, EntryRuntimeManager, MemoryLearningUnavailable, MemoryLearningWorkerLimits,
};

#[test]
fn recovered_cache_entry_settles_backlog_once_and_stays_stopped() {
    let root = temp_store("capacity");
    let config = runtime_config(&root);
    let manager = EntryRuntimeManager::from_factory(
        EntryRuntimeFactory::open(config.base_config()).unwrap(),
        Some(1),
    )
    .unwrap();
    let open = |chat: &str| {
        let mut scope = config.runtime_scope();
        scope.scope.chat_id = chat.into();
        manager.runtime_for_scope(scope).unwrap()
    };
    let fake = FakeOpenAiServer::start();
    let limit = MemoryLearningWorkerLimits::default().max_attachments;
    let mut held: Vec<_> = (0..limit).map(|i| open(&format!("held-{i}"))).collect();
    configure_model(&held[0], &fake);
    let target = open("chat-a");
    assert_eq!(
        target.memory_learning_unavailable_at_open(),
        Some(MemoryLearningUnavailable::AtCapacity)
    );
    let queued = target
        .runtime()
        .finalize_turn(finalize_request("backlog", "queued"))
        .unwrap();
    let job_id = queued.memory_consolidation.job_id.unwrap();
    assert_eq!(fake.calls.load(Ordering::SeqCst), 0);
    drop(held.pop());
    let barrier = std::sync::Barrier::new(4);
    std::thread::scope(|threads| {
        for _ in 0..4 {
            threads.spawn(|| {
                barrier.wait();
                let same = open("chat-a");
                assert!(Arc::ptr_eq(&target, &same));
                attachment_report(&same);
            });
        }
    });
    wait_for_job(&target, &job_id, PostTurnGovernanceJobStatusV2::Succeeded);
    wait_for_completed_job_reports(&[&target], 1);
    let job = target
        .runtime()
        .governance_job_status(bm_sdk::MemoryGovernanceJobStatusRequest { job_id })
        .unwrap()
        .job;
    assert!(job.receipt.is_some());
    assert_eq!(service_report(&target).attachment_count, limit);
    let pending = open("pending-at-stop");
    assert_eq!(
        pending.memory_learning_unavailable_at_open(),
        Some(MemoryLearningUnavailable::AtCapacity)
    );
    target
        .shutdown_memory_learning_service(Instant::now() + Duration::from_secs(5))
        .unwrap();
    let calls = fake.calls.load(Ordering::SeqCst);
    assert!(calls > 0);
    drop(held);
    let still_pending = open("pending-at-stop");
    assert!(Arc::ptr_eq(&pending, &still_pending));
    let mut post_stop = finalize_request("after-stop", "after-stop");
    post_stop.turn.conversation.chat_id = "pending-at-stop".into();
    still_pending.runtime().finalize_turn(post_stop).unwrap();
    assert_eq!(service_report(&still_pending).state, "stopped");
    assert_eq!(service_report(&still_pending).completed_jobs, 1);
    assert_eq!(fake.calls.load(Ordering::SeqCst), calls);
    drop((manager, target, pending, still_pending));
    std::fs::remove_file(root).unwrap();
}
