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
fn embedded_persistent_store_recovers_redo_wal_survives_torn_staging_and_low_mem_reboot() {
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

    // 1. Torn / truncated `wal.t` staging write before atomic rename MUST NOT brick open().
    std::fs::write(bm_root.join("wal.t"), b"BMWAL\x02\x00\x05torn").unwrap();
    let after_torn_staging = support::open_store(config.clone()).unwrap();
    assert!(after_torn_staging.open_report().repair.repaired);
    assert!(after_torn_staging
        .open_report()
        .repair
        .findings
        .contains(&"discarded_incomplete_staging_wal".to_string()));
    assert_eq!(
        after_torn_staging.state_fs().read("cfg/mode").unwrap(),
        Some(b"v1".to_vec())
    );
    assert!(!bm_root.join("wal.t").exists());
    let post_staging_events = after_torn_staging.read_events().unwrap().len();
    assert!(post_staging_events >= baseline_event_count);
    drop(after_torn_staging);

    // 2. Power loss after `wal.b` activation with torn `.b` target file and torn `ev.jl` line.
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

    let build_wal = |tx_id: &str, ns: &str, key: &str, val: &[u8], prefix_len: u32| -> Vec<u8> {
        let mut raw = Vec::new();
        raw.extend_from_slice(b"BMWAL\x02");
        raw.extend_from_slice(&(tx_id.len() as u16).to_be_bytes());
        raw.extend_from_slice(tx_id.as_bytes());
        raw.extend_from_slice(&2u32.to_be_bytes()); // 2 records: PutBlob + AppendEvents(empty)
        raw.push(0x03); // TAG_PUT_BLOB
        raw.extend_from_slice(&(ns.len() as u16).to_be_bytes());
        raw.extend_from_slice(&(key.len() as u16).to_be_bytes());
        raw.extend_from_slice(&(val.len() as u32).to_be_bytes());
        raw.extend_from_slice(ns.as_bytes());
        raw.extend_from_slice(key.as_bytes());
        raw.extend_from_slice(val);
        raw.push(0x05); // TAG_APPEND_EVENTS
        raw.extend_from_slice(&prefix_len.to_be_bytes());
        raw.extend_from_slice(&2048u32.to_be_bytes());
        raw.extend_from_slice(&0u32.to_be_bytes());
        let digest: [u8; 32] = Sha256::digest(&raw).into();
        raw.extend_from_slice(&digest);
        raw
    };

    let valid_wal = build_wal(
        "tx-commit-redo",
        "state_fs",
        "cfg/mode",
        b"v2",
        post_staging_events as u32,
    );
    std::fs::write(bm_root.join("wal.b"), &valid_wal).unwrap();

    let replayed = support::open_store(config.clone()).unwrap();
    assert!(replayed.open_report().repair.repaired);
    assert!(replayed
        .open_report()
        .repair
        .findings
        .contains(&"replayed_committed_redo_wal".to_string()));
    assert_eq!(
        replayed.state_fs().read("cfg/mode").unwrap(),
        Some(b"v2".to_vec())
    );
    assert!(!bm_root.join("wal.b").exists());
    drop(replayed);

    // 3. Low-memory contracted reboot must still open valid persisted historical data.
    let mut low_mem_budget = support::open_store(config.clone())
        .unwrap()
        .capacity()
        .into_runtime_budget();
    low_mem_budget.event_log_max_items = 2;
    let low_mem_cfg = config
        .clone()
        .try_with_nonproduction_store_budget_limit(low_mem_budget)
        .unwrap();
    let reopened_low_mem = support::open_store(low_mem_cfg).unwrap();
    assert_eq!(
        reopened_low_mem.state_fs().read("cfg/mode").unwrap(),
        Some(b"v2".to_vec())
    );
    drop(reopened_low_mem);

    // 4. Tampered SHA-256 trailer in `wal.b` must fail closed with repair_required stage.
    let mut tampered = valid_wal;
    let last = tampered.len() - 1;
    tampered[last] ^= 0xff;
    std::fs::write(bm_root.join("wal.b"), &tampered).unwrap();
    let err = match support::open_store(config) {
        Ok(_) => panic!("tampered committed WAL digest must fail closed"),
        Err(err) => err,
    };
    assert_eq!(err.stage(), "memory_write_transaction_repair_required");

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn embedded_persistent_store_survives_spiffs_compat_empty_lane_removal_and_includes_io_paths() {
    let mount = std::env::temp_dir().join(format!(
        "bm-esp-spiffs-compat-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&mount).unwrap();
    let bm_root = mount.join("bm");
    std::fs::create_dir(&bm_root).unwrap();
    let config =
        StoreBackendConfig::embedded_persistent(&bm_root, ProfileId::EspEmbeddedSdk).unwrap();

    // 1. Open on pre-created empty `/storage/bm`, then simulate SPIFFS_COMPAT removing empty `j/` and `b/`.
    let platform = support::open_store(config.clone()).unwrap();
    std::fs::remove_dir_all(bm_root.join("j")).unwrap();
    std::fs::remove_dir_all(bm_root.join("b")).unwrap();

    // Live writes must recreate missing `j/` and `b/` parent directories on the fly.
    platform
        .state_fs()
        .write("wifi/ssid", b"beetle-5g")
        .unwrap();
    let skill = support::seed_runtime_skill(&platform, "vfs-resilient-skill");
    assert!(bm_root.join("j").is_dir());
    assert!(bm_root.join("b").is_dir());
    drop(platform);

    // 2. Delete all `b/` files and remove `b/` directory (as SPIFFS_COMPAT `rmdirs` does when last file unlinks),
    //    then verify `open()` treats missing `b/` lane as empty rather than failing with ENOENT.
    std::fs::remove_dir_all(bm_root.join("b")).unwrap();
    let reopened = support::open_store(config.clone()).unwrap();
    assert_eq!(
        support::read_runtime_skill_owner(&reopened, &skill.physical_key),
        skill
    );
    drop(reopened);

    // 3. Inject directory collision on `mf.j` staging path to verify IO errors include `op(path)`.
    std::fs::create_dir(bm_root.join("mf.t")).unwrap();
    let err = match support::open_store(config) {
        Ok(_) => panic!("directory at mf.t must fail open with path context"),
        Err(err) => err,
    };
    let msg = err.to_string();
    assert!(
        msg.contains("mf.t") && (msg.contains("remove_file(") || msg.contains("open_write(")),
        "expected operation + file path in IO error, got: {msg}"
    );

    let _ = std::fs::remove_dir_all(&mount);
}
