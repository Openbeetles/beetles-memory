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
    platform.state_fs().write("b", b"2").unwrap();
    let error = platform
        .state_fs()
        .write("c", b"3")
        .expect_err("owner and audit event must fail atomically at capacity");

    let events = platform.read_events().unwrap();
    assert_eq!(error.stage(), "store_budget_exceeded");
    assert_eq!(events.len(), 2);
    assert_eq!(platform.state_fs().read("a").unwrap(), Some(b"1".to_vec()));
    assert_eq!(platform.state_fs().read("b").unwrap(), Some(b"2".to_vec()));
    assert_eq!(platform.state_fs().read("c").unwrap(), None);
}

#[test]
fn embedded_sdk_store_keeps_lightweight_runtime_paths_available() {
    let platform =
        support::open_store(StoreBackendConfig::embedded(ProfileId::EspEmbeddedSdk).unwrap())
            .unwrap();

    let skill = support::seed_runtime_skill(&platform, "runtime-lite");
    platform.memory_store().set_memory("hello").unwrap();

    assert_eq!(platform.memory_store().get_memory().unwrap(), "hello");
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
        let runtime = support::runtime_for_scope(&platform, "space:test", 120);
        let skill = support::seed_runtime_skill(&platform, "esp-flash-skill");
        platform
            .memory_store()
            .set_memory("remember wifi ssid is beetle-lab")
            .unwrap();
        platform.state_fs().write("soul/anchor", b"steady").unwrap();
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
    assert_eq!(
        reopened.memory_store().get_memory().unwrap(),
        "remember wifi ssid is beetle-lab"
    );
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

    // 1. Torn / truncated `snap.t` staging snapshot MUST NOT brick open().
    std::fs::write(bm_root.join("snap.t"), b"BMSNP\x02\x00\x05torn").unwrap();
    let after_torn_staging = support::open_store(config.clone()).unwrap();
    assert!(after_torn_staging.open_report().repair.repaired);
    assert!(after_torn_staging
        .open_report()
        .repair
        .findings
        .contains(&"discarded_incomplete_staging_snapshot".to_string()));
    assert_eq!(
        after_torn_staging.state_fs().read("cfg/mode").unwrap(),
        Some(b"v1".to_vec())
    );
    assert!(!bm_root.join("snap.t").exists());
    let post_staging_events = after_torn_staging.read_events().unwrap().len();
    assert!(post_staging_events >= baseline_event_count);
    drop(after_torn_staging);

    // 2. Power loss mid-append on `wal.log` (truncated tail frame) + valid preceding JSON redo frame.
    let build_json_wal_frame = |base_snapshot_epoch: u64,
                                tx_id: &str,
                                ns: &str,
                                key: &str,
                                raw_json: &[u8],
                                prefix_len: u32|
     -> Vec<u8> {
        let mut raw = Vec::new();
        raw.extend_from_slice(b"BMWAL\x02");
        raw.extend_from_slice(&(tx_id.len() as u16).to_be_bytes());
        raw.extend_from_slice(tx_id.as_bytes());
        raw.extend_from_slice(&2u32.to_be_bytes());
        raw.push(0x01); // TAG_PUT_JSON
        raw.extend_from_slice(&(ns.len() as u16).to_be_bytes());
        raw.extend_from_slice(&(key.len() as u16).to_be_bytes());
        raw.extend_from_slice(&(raw_json.len() as u32).to_be_bytes());
        raw.extend_from_slice(ns.as_bytes());
        raw.extend_from_slice(key.as_bytes());
        raw.extend_from_slice(raw_json);
        raw.push(0x05); // TAG_APPEND_EVENTS
        raw.extend_from_slice(&prefix_len.to_be_bytes());
        raw.extend_from_slice(&0u32.to_be_bytes());
        raw.extend_from_slice(&0u32.to_be_bytes());
        let digest: [u8; 32] = Sha256::digest(&raw).into();
        raw.extend_from_slice(&digest);
        let mut frame = Vec::with_capacity(16 + raw.len());
        frame.extend_from_slice(b"BMWF");
        frame.extend_from_slice(&base_snapshot_epoch.to_be_bytes());
        frame.extend_from_slice(&(raw.len() as u32).to_be_bytes());
        frame.extend_from_slice(&raw);
        frame
    };

    let recovered_sense = bm_core::memory::WorldSense {
        current_scene: "recovered-from-wal".to_string(),
        ..bm_core::memory::WorldSense::default()
    };
    let recovered_json = serde_json::to_vec(&recovered_sense).unwrap();
    let valid_frame = build_json_wal_frame(
        0,
        "tx-commit-redo",
        "world_sense",
        "wal-recovered",
        &recovered_json,
        post_staging_events as u32,
    );
    {
        use std::io::Write as _;
        let mut wal = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(bm_root.join("wal.log"))
            .unwrap();
        wal.write_all(&valid_frame).unwrap();
        // Simulate torn power-loss tail frame (claims 512 bytes payload, only 4 bytes flushed).
        wal.write_all(b"BMWF\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x02\x00half")
            .unwrap();
    }

    let replayed = support::open_store(config.clone()).unwrap();
    assert!(replayed.open_report().repair.repaired);
    assert!(replayed
        .open_report()
        .repair
        .findings
        .contains(&"recovered_truncated_embedded_wal_tail".to_string()));
    assert_eq!(
        replayed.state_fs().read("cfg/mode").unwrap(),
        Some(b"v1".to_vec())
    );
    assert_eq!(
        replayed
            .world_sense_store()
            .get("wal-recovered")
            .unwrap()
            .unwrap()
            .current_scene,
        "recovered-from-wal"
    );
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
        Some(b"v1".to_vec())
    );
    assert_eq!(
        reopened_low_mem
            .world_sense_store()
            .get("wal-recovered")
            .unwrap()
            .unwrap()
            .current_scene,
        "recovered-from-wal"
    );
    drop(reopened_low_mem);

    // 4. Tampered SHA-256 trailer in a full-length `wal.log` frame must fail closed.
    let mut tampered = build_json_wal_frame(
        1,
        "tx-commit-tampered",
        "world_sense",
        "wal-tampered",
        &recovered_json,
        post_staging_events as u32,
    );
    let last = tampered.len() - 1;
    tampered[last] ^= 0xff;
    std::fs::write(bm_root.join("wal.log"), &tampered).unwrap();
    let err = match support::open_store(config) {
        Ok(_) => panic!("tampered committed WAL digest must fail closed"),
        Err(err) => err,
    };
    assert_eq!(err.stage(), "embedded_wal_recovery");
    assert!(err.to_string().contains("wal_sha256_mismatch"));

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

    // 1. Open on pre-created empty `/storage/bm`, write JSON, and verify `wal.log` + empty `b/`.
    let platform = support::open_store(config.clone()).unwrap();
    let skill = support::seed_runtime_skill(&platform, "vfs-resilient-skill");
    assert!(bm_root.join("wal.log").is_file());
    assert!(bm_root.join("b").is_dir());
    drop(platform);

    // 2. Simulate SPIFFS_COMPAT `rmdirs` removing empty `b/` directory: `open()` must recreate `b/`
    //    and succeed cleanly on a JSON-only store, then persist subsequent blob writes across reboot.
    std::fs::remove_dir(bm_root.join("b")).unwrap();
    let reopened = support::open_store(config.clone()).unwrap();
    assert!(bm_root.join("b").is_dir());
    assert_eq!(
        support::read_runtime_skill_owner(&reopened, &skill.physical_key),
        skill
    );
    reopened
        .state_fs()
        .write("wifi/ssid", b"beetle-5g")
        .unwrap();
    drop(reopened);
    let reopened_blob = support::open_store(config.clone()).unwrap();
    assert_eq!(
        reopened_blob.state_fs().read("wifi/ssid").unwrap(),
        Some(b"beetle-5g".to_vec())
    );
    drop(reopened_blob);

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

#[test]
fn custom_embedded_storage_io_routes_zero_os_fs_and_commits_in_single_append() {
    use bm_sdk::EmbeddedStorageIo;
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct VirtualSramActorIo {
        files: Mutex<BTreeMap<String, Vec<u8>>>,
        append_calls: AtomicUsize,
        atomic_write_calls: AtomicUsize,
        durable_write_calls: AtomicUsize,
    }

    impl EmbeddedStorageIo for VirtualSramActorIo {
        fn ensure_dir(&self, _rel_path: &str) -> bm_core::Result<()> {
            Ok(())
        }
        fn file_exists(&self, rel_path: &str) -> bm_core::Result<bool> {
            Ok(self.files.lock().unwrap().contains_key(rel_path))
        }
        fn read_file_optional(
            &self,
            rel_path: &str,
            max_bytes: usize,
        ) -> bm_core::Result<Option<Vec<u8>>> {
            let map = self.files.lock().unwrap();
            let Some(bytes) = map.get(rel_path) else {
                return Ok(None);
            };
            if bytes.len() > max_bytes {
                return Err(bm_core::Error::config(
                    "virtual_io",
                    "virtual file exceeds max_bytes",
                ));
            }
            Ok(Some(bytes.clone()))
        }
        fn write_file_durable(
            &self,
            rel_path: &str,
            bytes: &[u8],
            _fsync: bool,
        ) -> bm_core::Result<()> {
            self.durable_write_calls.fetch_add(1, Ordering::SeqCst);
            self.files
                .lock()
                .unwrap()
                .insert(rel_path.to_owned(), bytes.to_vec());
            Ok(())
        }
        fn write_file_atomic(
            &self,
            _staging_rel: &str,
            final_rel: &str,
            bytes: &[u8],
            _fsync: bool,
        ) -> bm_core::Result<()> {
            self.atomic_write_calls.fetch_add(1, Ordering::SeqCst);
            self.files
                .lock()
                .unwrap()
                .insert(final_rel.to_owned(), bytes.to_vec());
            Ok(())
        }
        fn append_file_durable(
            &self,
            rel_path: &str,
            bytes: &[u8],
            _fsync: bool,
        ) -> bm_core::Result<()> {
            self.append_calls.fetch_add(1, Ordering::SeqCst);
            self.files
                .lock()
                .unwrap()
                .entry(rel_path.to_owned())
                .or_default()
                .extend_from_slice(bytes);
            Ok(())
        }
        fn remove_file_if_present(&self, rel_path: &str) -> bm_core::Result<()> {
            self.files.lock().unwrap().remove(rel_path);
            Ok(())
        }
        fn list_files_optional(&self, rel_dir: &str) -> bm_core::Result<Vec<String>> {
            let prefix = format!("{rel_dir}/");
            let map = self.files.lock().unwrap();
            Ok(map
                .keys()
                .filter_map(|k| k.strip_prefix(&prefix).map(str::to_owned))
                .collect())
        }
    }

    let actor_io = Arc::new(VirtualSramActorIo::default());
    let nonexistent_root = "/__nonexistent_virtual_esp32_sram_actor__/bm";
    let config =
        StoreBackendConfig::embedded_persistent(nonexistent_root, ProfileId::EspEmbeddedSdk)
            .unwrap()
            .with_embedded_storage_io(actor_io.clone());

    let platform = support::open_store(config.clone()).unwrap();
    assert!(!std::path::Path::new(nonexistent_root).exists());

    let appends_before = actor_io.append_calls.load(Ordering::SeqCst);
    let atomic_before = actor_io.atomic_write_calls.load(Ordering::SeqCst);
    let durable_before = actor_io.durable_write_calls.load(Ordering::SeqCst);

    let state = bm_core::memory::ExecutionState {
        goal: "single sequential append turn".to_string(),
        ..bm_core::memory::ExecutionState::default()
    };
    platform
        .execution_state_store()
        .set("chat-sram", &state)
        .unwrap();

    assert_eq!(
        actor_io.append_calls.load(Ordering::SeqCst) - appends_before,
        1,
        "foreground JSON+event transaction must execute exactly 1 sequential append on wal.log"
    );
    assert_eq!(
        actor_io.atomic_write_calls.load(Ordering::SeqCst) - atomic_before,
        0,
        "foreground turn must perform zero staging+rename overwrites"
    );
    assert_eq!(
        actor_io.durable_write_calls.load(Ordering::SeqCst) - durable_before,
        0,
        "foreground turn must perform zero scattered .j file writes"
    );
    drop(platform);

    let reopened = support::open_store(config).unwrap();
    assert_eq!(
        reopened
            .execution_state_store()
            .get("chat-sram")
            .unwrap()
            .unwrap()
            .goal,
        "single sequential append turn"
    );
}

#[test]
fn previous_store_format_preserves_embedded_manifest_staging_and_data() {
    let root = std::env::temp_dir().join(format!(
        "bm-format-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let config = StoreBackendConfig::embedded_persistent(&root, ProfileId::EspEmbeddedSdk).unwrap();
    let store = support::open_store(config.clone()).unwrap();
    store.state_fs().write("anchor", b"keep").unwrap();
    drop(store);
    let manifest = root.join("mf.j");
    let mut value: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&manifest).unwrap()).unwrap();
    assert_eq!(value["schema_version"], 37);
    value["schema_version"] = 36.into();
    std::fs::write(manifest, serde_json::to_vec(&value).unwrap()).unwrap();
    std::fs::write(root.join("mf.t"), b"unfinished old manifest").unwrap();
    std::fs::write(root.join("snap.t"), b"unfinished old snapshot").unwrap();
    let snapshot = || {
        let mut paths = Vec::new();
        collect_relative_paths(&root, &root, &mut paths);
        paths
            .into_iter()
            .map(|p| {
                let path = root.join(&p);
                let data = path.is_file().then(|| std::fs::read(path).unwrap());
                (p, data)
            })
            .collect::<std::collections::BTreeMap<_, _>>()
    };
    let before = snapshot();
    let error = support::open_store(config)
        .err()
        .expect("old schema denied");
    assert_eq!(error.stage(), "embedded_flash_store");
    assert!(error
        .to_string()
        .contains("unsupported_store_schema_version"));
    assert_eq!(before, snapshot());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn embedded_flash_discards_stale_wal_after_snapshot_switch_and_rejects_future_epoch() {
    let root = std::env::temp_dir().join(format!(
        "bm-stale-wal-epoch-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let config = StoreBackendConfig::embedded_persistent(&root, ProfileId::EspEmbeddedSdk).unwrap();
    let store = support::open_store(config.clone()).unwrap();
    store.state_fs().write("epoch/anchor", b"v1").unwrap();
    let expected_events = store.read_events().unwrap().len();
    drop(store);

    // Save epoch-0 wal.log containing the committed event before snapshot compaction.
    let stale_wal = std::fs::read(root.join("wal.log")).expect("epoch-0 wal.log");
    assert!(!stale_wal.is_empty());

    // Force a snapshot compaction (advancing snap.b to epoch 1 and deleting wal.log)
    // by appending a torn tail frame and reopening.
    {
        use std::io::Write as _;
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(root.join("wal.log"))
            .unwrap();
        f.write_all(b"BMWF\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x01\x00cut")
            .unwrap();
    }
    let compacted = support::open_store(config.clone()).unwrap();
    assert!(root.join("snap.b").exists());
    assert!(!root.join("wal.log").exists());
    assert_eq!(
        compacted.state_fs().read("epoch/anchor").unwrap(),
        Some(b"v1".to_vec())
    );
    drop(compacted);

    // Simulate crash window: snap.b is already at epoch 1 while old epoch-0 wal.log remains.
    std::fs::write(root.join("wal.log"), &stale_wal).unwrap();
    let recovered = support::open_store(config.clone()).unwrap();
    assert!(recovered.open_report().repair.repaired);
    assert!(
        recovered
            .open_report()
            .repair
            .findings
            .contains(&"discarded_stale_wal_after_snapshot_switch".to_string()),
        "stale WAL must be discarded cleanly instead of replaying duplicate events"
    );
    assert!(!root.join("wal.log").exists());
    assert_eq!(
        recovered.state_fs().read("epoch/anchor").unwrap(),
        Some(b"v1".to_vec())
    );
    assert_eq!(recovered.read_events().unwrap().len(), expected_events);
    recovered.state_fs().write("epoch/next", b"v2").unwrap();
    let next_wal = std::fs::read(root.join("wal.log")).unwrap();
    assert_eq!(u64::from_be_bytes(next_wal[4..12].try_into().unwrap()), 1);
    drop(recovered);

    // Future-epoch WAL frame (base_snapshot_epoch = 999 > snap.b epoch) must fail closed.
    let mut future_wal = stale_wal;
    future_wal[4..12].copy_from_slice(&999u64.to_be_bytes());
    std::fs::write(root.join("wal.log"), &future_wal).unwrap();
    let err = support::open_store(config)
        .err()
        .expect("future-epoch WAL must fail closed");
    assert_eq!(err.stage(), "embedded_flash_store");
    assert!(
        err.to_string().contains("wal_snapshot_epoch_mismatch"),
        "unexpected error: {err}"
    );
    let _ = std::fs::remove_dir_all(root);
}
