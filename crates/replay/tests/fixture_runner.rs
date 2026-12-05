use bm_replay::{build_sdk_memory_harness_fixture, run_replay_fixture, ReplayRunnerConfig};
use bm_sdk::{ProfileId, StoreBackendConfig};

#[test]
fn fixture_runner_executes_sdk_operations_across_store_backends() {
    let profile = ProfileId::native_dev_full().expect("host-native dev-full profile");
    let fixture = build_sdk_memory_harness_fixture(profile).expect("harness fixture");
    let in_memory = run_replay_fixture(
        &fixture,
        ReplayRunnerConfig::for_backend(StoreBackendConfig::in_memory(profile).unwrap()).unwrap(),
    )
    .expect("in-memory replay");
    assert!(in_memory.passed, "{:?}", in_memory.failures);
    assert_eq!(in_memory.operations_run, fixture.operations.len());

    #[cfg(feature = "sqlite-store")]
    {
        let root = std::env::temp_dir().join(format!(
            "beetle-memory-replay-fixture-{}",
            std::process::id()
        ));
        let db = root.join("memory.sqlite");
        let sqlite = run_replay_fixture(
            &fixture,
            ReplayRunnerConfig::for_backend(StoreBackendConfig::sqlite(&db, profile).unwrap())
                .unwrap(),
        )
        .expect("SQLite replay");
        assert!(sqlite.passed, "{:?}", sqlite.failures);
        assert_eq!(sqlite.operations_run, fixture.operations.len());
        assert_eq!(sqlite.state_fingerprint, in_memory.state_fingerprint);
        std::fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn fixture_runner_rejects_profile_backend_mismatch_before_runtime_work() {
    let fixture = build_sdk_memory_harness_fixture(
        ProfileId::native_dev_full().expect("host-native dev-full profile"),
    )
    .expect("harness fixture");
    let report = run_replay_fixture(
        &fixture,
        ReplayRunnerConfig::for_backend(
            StoreBackendConfig::in_memory(ProfileId::LinuxDeviceStandaloneMemory).unwrap(),
        )
        .unwrap(),
    )
    .expect("mismatch report");

    assert!(!report.passed);
    assert_eq!(report.operations_run, 0);
    assert_eq!(report.failures[0].stage, "fixture_profile");
}
