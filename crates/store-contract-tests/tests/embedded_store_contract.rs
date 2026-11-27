mod support;
use bm_core::feature_gate::ProfileId;
use bm_core::platform::Platform;
use bm_sdk::nonproduction_replay_harness::StoreBackendConfig;

#[test]
fn embedded_store_rejects_transaction_before_append_only_audit_overflow() {
    let mut budget =
        support::open_store(StoreBackendConfig::embedded(ProfileId::EspStandaloneMemory).unwrap())
            .unwrap()
            .capacity()
            .into_runtime_budget();
    budget.event_log_max_items = 2;
    let config = StoreBackendConfig::embedded(ProfileId::EspStandaloneMemory)
        .unwrap()
        .try_with_nonproduction_store_budget_limit(budget)
        .expect("append-only audit budget must be a valid semantic contraction");

    let platform = support::open_store(config).unwrap();
    platform.state_fs().write("a", b"1").unwrap();
    let error = platform
        .state_fs()
        .write("b", b"2")
        .expect_err("owner and audit event must fail atomically at capacity");

    let events = platform.read_events().unwrap();
    assert_eq!(error.stage(), "store_budget_exceeded");
    assert_eq!(events.len(), 2);
    assert_eq!(platform.state_fs().read("a").unwrap(), Some(b"1".to_vec()));
    assert_eq!(platform.state_fs().read("b").unwrap(), None);
}

#[test]
fn embedded_sdk_store_keeps_lightweight_runtime_paths_available() {
    let platform =
        support::open_store(StoreBackendConfig::embedded(ProfileId::EspEmbeddedSdk).unwrap())
            .unwrap();

    platform
        .session_store()
        .append("chat-a", "user", "hello")
        .unwrap();
    let skill = support::seed_runtime_skill(&platform, "runtime-lite");

    assert_eq!(platform.session_store().message_count("chat-a").unwrap(), 1);
    assert_eq!(
        support::read_runtime_skill_owner(&platform, &skill.physical_key),
        skill
    );
}

#[test]
fn embedded_store_enforces_snapshot_runtime_budget() {
    let mut budget =
        support::open_store(StoreBackendConfig::embedded(ProfileId::EspStandaloneMemory).unwrap())
            .unwrap()
            .capacity()
            .into_runtime_budget();
    budget.export_max_bytes = 64;
    let config = StoreBackendConfig::embedded(ProfileId::EspStandaloneMemory)
        .unwrap()
        .try_with_nonproduction_store_budget_limit(budget)
        .expect("snapshot budget must be a valid semantic contraction");

    let platform = support::open_store(config).unwrap();
    platform
        .state_fs()
        .write(
            "runtime/state.json",
            b"payload larger than the tiny snapshot budget",
        )
        .unwrap();

    let err = platform
        .export_store_snapshot()
        .expect_err("oversized embedded snapshot must be rejected");

    assert_eq!(err.stage(), "store_budget_exceeded");
    assert!(err.to_string().contains("snapshot"));
}

#[test]
fn embedded_snapshot_import_rejects_event_lineage_that_exceeds_ring() {
    let source = support::open_store_in_memory(
        StoreBackendConfig::in_memory(
            ProfileId::native_dev_full().expect("native dev-full profile"),
        )
        .unwrap(),
    )
    .unwrap();
    source.state_fs().write("a", b"1").unwrap();
    source.state_fs().write("b", b"2").unwrap();
    source.state_fs().write("c", b"3").unwrap();
    let snapshot = source.export_store_snapshot().unwrap();
    assert!(snapshot.events.len() > 2);

    let mut budget =
        support::open_store(StoreBackendConfig::embedded(ProfileId::EspStandaloneMemory).unwrap())
            .unwrap()
            .capacity()
            .into_runtime_budget();
    budget.event_log_max_items = 2;
    budget.snapshot_max_bytes = 1024 * 1024;
    let config = StoreBackendConfig::embedded(ProfileId::EspStandaloneMemory)
        .unwrap()
        .try_with_nonproduction_store_budget_limit(budget)
        .expect("import budget must be a valid semantic contraction");
    let target = support::open_store(config).unwrap();
    target.state_fs().write("keep", b"target").unwrap();
    let before = target.export_store_snapshot().unwrap();

    let err = target
        .import_store_snapshot(&snapshot)
        .expect_err("embedded import must not truncate snapshot event lineage");

    assert_eq!(err.stage(), "store_budget_exceeded");
    assert!(err.to_string().contains("event lineage"));
    let after = target.export_store_snapshot().unwrap();
    assert_eq!(after.state_fingerprint(), before.state_fingerprint());
    assert_eq!(after.event_fingerprint(), before.event_fingerprint());
}

fn collect_relative_paths(base: &std::path::Path, dir: &std::path::Path, out: &mut Vec<String>) {
    for entry in std::fs::read_dir(dir).expect("read dir") {
        let entry = entry.expect("dir entry");
        let path = entry.path();
        let rel = path
            .strip_prefix(base)
            .expect("under mount")
            .to_string_lossy()
            .replace('\\', "/");
        out.push(rel);
        if path.is_dir() {
            collect_relative_paths(base, &path, out);
        }
    }
}

#[test]
fn embedded_persistent_store_survives_power_cycle_within_littlefs_31_byte_path_limit() {
    let mount = std::env::temp_dir().join(format!(
        "bm-esp-flash-reopen-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let bm_root = mount.join("bm");
    let config =
        StoreBackendConfig::embedded_persistent(&bm_root, ProfileId::EspEmbeddedSdk).unwrap();

    let (expected_skill, first_authority) = {
        let platform = support::open_store(config.clone()).unwrap();
        platform
            .session_store()
            .append("chat-a", "user", "remember wifi ssid is beetle-lab")
            .unwrap();
        platform.state_fs().write("soul/anchor", b"steady").unwrap();
        let skill = support::seed_runtime_skill(&platform, "esp-flash-skill");
        let runtime = support::runtime_for_scope(&platform, "space:test", 120);
        let engine = bm_sdk::MemoryLearningEngine::attach(std::sync::Arc::new(runtime))
            .expect("EspEmbeddedSdk should allow host-driven MemoryLearningEngine attachment");
        let authority = engine.attachment_identity().unwrap();
        (skill, authority)
    };

    let mut rel_paths = Vec::new();
    collect_relative_paths(&mount, &bm_root, &mut rel_paths);
    assert!(!rel_paths.is_empty());
    for rel in &rel_paths {
        assert!(
            rel.len() <= 31,
            "ESP LittleFS relative path '{rel}' ({} bytes) exceeds 31-byte limit",
            rel.len()
        );
    }

    let reopened = support::open_store(config).unwrap();
    assert!(!reopened.open_report().repair.repaired);
    assert_eq!(reopened.session_store().message_count("chat-a").unwrap(), 1);
    assert_eq!(
        reopened.state_fs().read("soul/anchor").unwrap(),
        Some(b"steady".to_vec())
    );
    let reopened_skill = support::read_runtime_skill_owner(&reopened, &expected_skill.physical_key);
    assert_eq!(reopened_skill, expected_skill);
    let reopened_runtime = support::runtime_for_scope(&reopened, "space:test", 130);
    let reopened_engine =
        bm_sdk::MemoryLearningEngine::attach(std::sync::Arc::new(reopened_runtime)).unwrap();
    assert!(
        first_authority
            .shares_store_and_registry_with(&reopened_engine.attachment_identity().unwrap()),
        "persistent embedded store authority digest must remain stable across reboot"
    );

    let _ = std::fs::remove_dir_all(&mount);
}

#[test]
fn embedded_persistent_store_recovers_prepared_and_committed_journals_and_rejects_tamper() {
    use sha2::{Digest, Sha256};

    let base = std::env::temp_dir().join(format!(
        "bm-esp-flash-recovery-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let bm_root = base.join("bm");
    let config =
        StoreBackendConfig::embedded_persistent(&bm_root, ProfileId::EspStandaloneMemory).unwrap();

    let baseline_event_count = {
        let platform = support::open_store(config.clone()).unwrap();
        platform.state_fs().write("cfg/mode", b"v1").unwrap();
        platform.read_events().unwrap().len()
    };

    // Simulate power loss mid-write during Prepared state: blob overwritten + torn event line.
    let mut blob_digest_hasher = Sha256::new();
    blob_digest_hasher.update(b"blob\0state_fs\0cfg/mode");
    let blob_hex = format!("{:x}", blob_digest_hasher.finalize());
    let blob_file = bm_root.join("b").join(format!("{}.b", &blob_hex[..20]));
    assert!(blob_file.exists(), "expected physical blob file to exist");
    std::fs::write(&blob_file, b"torn-partial-bytes").unwrap();
    {
        use std::io::Write as _;
        let mut ev = std::fs::OpenOptions::new()
            .append(true)
            .open(bm_root.join("ev.jl"))
            .unwrap();
        ev.write_all(b"{\"event_id\":\"torn-half-line").unwrap();
    }

    #[derive(serde::Serialize)]
    struct TestBlobEntry<'a> {
        namespace: &'a str,
        key: &'a str,
        value: Option<Vec<u8>>,
    }
    #[derive(serde::Serialize)]
    #[serde(tag = "kind", rename_all = "snake_case")]
    enum TestEventsImg {
        Append {
            prefix_len: usize,
            events: Vec<serde_json::Value>,
        },
    }
    #[derive(serde::Serialize)]
    struct TestImg<'a> {
        json: Vec<serde_json::Value>,
        blobs: Vec<TestBlobEntry<'a>>,
        events: TestEventsImg,
    }
    let before_img = TestImg {
        json: Vec::new(),
        blobs: vec![TestBlobEntry {
            namespace: "state_fs",
            key: "cfg/mode",
            value: Some(b"v1".to_vec()),
        }],
        events: TestEventsImg::Append {
            prefix_len: baseline_event_count,
            events: Vec::new(),
        },
    };
    let after_img = TestImg {
        json: Vec::new(),
        blobs: vec![TestBlobEntry {
            namespace: "state_fs",
            key: "cfg/mode",
            value: Some(b"v2".to_vec()),
        }],
        events: TestEventsImg::Append {
            prefix_len: baseline_event_count,
            events: Vec::new(),
        },
    };
    let checksum_payload = serde_json::to_vec(&(
        "embedded_tx_journal_v1",
        1u32,
        "tx-crash-1",
        &before_img,
        &after_img,
    ))
    .unwrap();
    let checksum = format!("sha256:{:x}", Sha256::digest(checksum_payload));
    let journal = serde_json::json!({
        "schema_version": 1,
        "transaction_id": "tx-crash-1",
        "before": before_img,
        "after": after_img,
        "checksum": checksum
    });
    std::fs::write(bm_root.join("tp.j"), serde_json::to_vec(&journal).unwrap()).unwrap();

    let rolled_back = support::open_store(config.clone()).unwrap();
    assert!(rolled_back.open_report().repair.repaired);
    assert_eq!(
        rolled_back.open_report().repair.findings,
        vec!["rolled_back_prepared_journal"]
    );
    assert_eq!(
        rolled_back.state_fs().read("cfg/mode").unwrap(),
        Some(b"v1".to_vec())
    );
    assert!(!bm_root.join("tp.j").exists());
    let post_rollback_events = rolled_back.read_events().unwrap().len();
    drop(rolled_back);

    // Simulate power loss after Commit marker `tc.j` landed, before cleanup.
    let before_img2 = TestImg {
        json: Vec::new(),
        blobs: vec![TestBlobEntry {
            namespace: "state_fs",
            key: "cfg/mode",
            value: Some(b"v1".to_vec()),
        }],
        events: TestEventsImg::Append {
            prefix_len: post_rollback_events,
            events: Vec::new(),
        },
    };
    let after_img2 = TestImg {
        json: Vec::new(),
        blobs: vec![TestBlobEntry {
            namespace: "state_fs",
            key: "cfg/mode",
            value: Some(b"v2".to_vec()),
        }],
        events: TestEventsImg::Append {
            prefix_len: post_rollback_events,
            events: Vec::new(),
        },
    };
    let checksum2 = format!(
        "sha256:{:x}",
        Sha256::digest(
            serde_json::to_vec(&(
                "embedded_tx_journal_v1",
                1u32,
                "tx-commit-2",
                &before_img2,
                &after_img2,
            ))
            .unwrap()
        )
    );
    let journal2 = serde_json::json!({
        "schema_version": 1,
        "transaction_id": "tx-commit-2",
        "before": before_img2,
        "after": after_img2,
        "checksum": checksum2
    });
    let marker2 = serde_json::json!({
        "schema_version": 1,
        "transaction_id": "tx-commit-2",
        "journal_checksum": checksum2
    });
    std::fs::write(bm_root.join("tp.j"), serde_json::to_vec(&journal2).unwrap()).unwrap();
    std::fs::write(bm_root.join("tc.j"), serde_json::to_vec(&marker2).unwrap()).unwrap();

    let replayed = support::open_store(config.clone()).unwrap();
    assert!(replayed.open_report().repair.repaired);
    assert_eq!(
        replayed.open_report().repair.findings,
        vec!["replayed_committed_journal"]
    );
    assert_eq!(
        replayed.state_fs().read("cfg/mode").unwrap(),
        Some(b"v2".to_vec())
    );
    assert!(!bm_root.join("tp.j").exists());
    assert!(!bm_root.join("tc.j").exists());
    drop(replayed);

    // Tampered checksum in `tp.j` must fail closed with repair_required stage.
    let mut tampered = journal2;
    tampered["checksum"] = serde_json::Value::String("sha256:bad".to_string());
    std::fs::write(bm_root.join("tp.j"), serde_json::to_vec(&tampered).unwrap()).unwrap();
    let err = match support::open_store(config) {
        Ok(_) => panic!("tampered journal checksum must fail closed"),
        Err(err) => err,
    };
    assert_eq!(err.stage(), "memory_write_transaction_repair_required");

    let _ = std::fs::remove_dir_all(&base);
}
