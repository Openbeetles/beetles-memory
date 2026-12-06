use super::*;
use std::sync::Barrier;

#[test]
fn concurrent_duplicate_handle_release_removes_only_its_registration() {
    let store = MemoryStoreHandle::open(
        StoreBackendConfig::in_memory(support::host_production_profile()).unwrap(),
    )
    .unwrap();
    let registry = two_agent_registry();
    let runtime = |name| runtime_for_subject(store.clone(), registry.clone(), name);
    let governor = |name| {
        runtime_for_subject_and_actor(
            store.clone(),
            registry.clone(),
            name,
            &bm_sdk::system_governor_subject_id("owner-shared"),
        )
    };
    let owner = governor("agent-a");
    let (service, _anchor) = MemoryLearningService::builder(runtime("agent-a"))
        .control_authorities(owner.learning_service_control_authorities().unwrap())
        .binding_source(Arc::new(NoBindingSource))
        .credential_resolver(Arc::new(UnusedCredentialResolver))
        .start()
        .unwrap();
    let target = runtime("agent-b");
    let controls = governor("agent-b")
        .learning_service_control_authorities()
        .unwrap();
    let attach = || {
        service
            .attach_runtime(target.clone(), controls.clone())
            .unwrap()
    };
    let count = || {
        service
            .status(MemoryLearningServiceStatusRequest {
                authority: owner.learning_service_status_authority().unwrap(),
            })
            .unwrap()
            .attachment_count
    };
    let first = attach();
    let second = attach();
    let third = attach();
    assert_eq!(count(), 2);
    first.detach().unwrap();
    first.detach().unwrap();
    assert!(first.wake().is_err());
    second.wake().unwrap();
    assert_eq!(count(), 2);

    let barrier = Barrier::new(2);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            barrier.wait();
            second.detach().unwrap();
        });
        scope.spawn(|| {
            barrier.wait();
            third.detach().unwrap();
        });
    });
    // Both handles are still allocated, but their host ownership has ended.
    assert_eq!(count(), 1);
    let replacement = attach();
    let peer = attach();
    drop((first, second, third));
    assert_eq!(count(), 2);
    std::thread::scope(|scope| {
        let barrier = &barrier;
        for handle in [replacement, peer] {
            scope.spawn(move || {
                barrier.wait();
                drop(handle);
            });
        }
    });
    assert_eq!(count(), 1);
    service
        .shutdown(Instant::now() + Duration::from_secs(2))
        .unwrap();
}
