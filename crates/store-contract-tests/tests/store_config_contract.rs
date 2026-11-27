mod support;
use std::path::PathBuf;

use bm_core::feature_gate::ProfileId;
use bm_core::platform::MemorySystemKind;
use bm_sdk::nonproduction_replay_harness::{
    StoreBackendConfig, StoreBackendKind, StoreRepairPolicy, STORE_SCHEMA_ID,
};

fn temp_root(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "beetle-memory-store-config-{name}-{}",
        std::process::id()
    ))
}

#[test]
fn sqlite_backend_is_rejected_for_esp_profiles() {
    let err = StoreBackendConfig::sqlite(
        temp_root("esp-sqlite").join("memory.sqlite3"),
        ProfileId::EspStandaloneMemory,
    )
    .expect_err("esp standalone memory must not accept sqlite store");

    assert_eq!(err.stage(), "store_backend_config");
    assert!(err.to_string().contains("sqlite"));

    let err = StoreBackendConfig::sqlite(
        temp_root("esp-embedded-sqlite").join("memory.sqlite3"),
        ProfileId::EspEmbeddedSdk,
    )
    .expect_err("esp embedded sdk must not accept sqlite store");

    assert_eq!(err.stage(), "store_backend_config");
    assert!(err.to_string().contains("sqlite"));
}

#[test]
fn file_backend_is_rejected_for_esp_profiles() {
    let err = StoreBackendConfig::file(temp_root("esp-file"), ProfileId::EspStandaloneMemory)
        .expect_err("esp standalone memory must not accept file store");

    assert_eq!(err.stage(), "store_backend_config");
    assert!(err.to_string().contains("embedded or in-memory"));

    let err = StoreBackendConfig::file(temp_root("esp-embedded-file"), ProfileId::EspEmbeddedSdk)
        .expect_err("esp embedded sdk must not accept file store");

    assert_eq!(err.stage(), "store_backend_config");
    assert!(err.to_string().contains("embedded or in-memory"));
}

#[test]
fn desktop_and_server_profiles_accept_file_and_sqlite_backends() {
    let file = StoreBackendConfig::file(
        temp_root("desktop-file"),
        ProfileId::DesktopMacosEmbeddedSdk,
    )
    .expect("desktop profile should accept file store");
    assert_eq!(file.backend(), StoreBackendKind::File);
    assert_eq!(file.schema_id(), STORE_SCHEMA_ID);
    assert_eq!(file.repair_policy(), StoreRepairPolicy::ReportOnly);

    let linux_desktop = StoreBackendConfig::sqlite(
        temp_root("desktop-linux-sqlite").join("memory.sqlite3"),
        ProfileId::DesktopLinuxEmbeddedSdk,
    )
    .expect("Linux desktop embedded profile should accept sqlite store");
    assert_eq!(linux_desktop.backend(), StoreBackendKind::Sqlite);
    assert_eq!(
        linux_desktop.memory_system_kind(),
        MemorySystemKind::SdkEmbedded
    );

    let sqlite = StoreBackendConfig::sqlite(
        temp_root("server-sqlite").join("memory.sqlite3"),
        ProfileId::ServerLinuxMemoryGateway,
    )
    .expect("server memory gateway should accept sqlite store");
    assert_eq!(sqlite.backend(), StoreBackendKind::Sqlite);
    assert_eq!(sqlite.schema_id(), STORE_SCHEMA_ID);
}

#[test]
fn path_budget_is_profile_specific_and_shorter_for_embedded_profiles() {
    let esp = StoreBackendConfig::embedded(ProfileId::EspEmbeddedSdk)
        .expect("esp embedded sdk should accept embedded store");
    let desktop = StoreBackendConfig::file(
        temp_root("desktop-path-budget"),
        ProfileId::DesktopMacosEmbeddedSdk,
    )
    .expect("desktop profile should accept file store");
    let server = StoreBackendConfig::sqlite(
        temp_root("server-path-budget").join("memory.sqlite3"),
        ProfileId::ServerLinuxDevFull,
    )
    .expect("server profile should accept sqlite store");
    let linux_desktop = StoreBackendConfig::file(
        temp_root("desktop-linux-path-budget"),
        ProfileId::DesktopLinuxEmbeddedSdk,
    )
    .expect("Linux desktop embedded profile should accept file store");

    assert!(esp.path_budget().max_file_name_bytes < desktop.path_budget().max_file_name_bytes);
    assert!(desktop.path_budget().max_file_name_bytes < server.path_budget().max_file_name_bytes);
    assert!(
        esp.path_budget().max_relative_path_bytes < desktop.path_budget().max_relative_path_bytes
    );
    assert_eq!(linux_desktop.path_budget().max_relative_path_bytes, 1024);
    assert_eq!(linux_desktop.path_budget().max_file_name_bytes, 128);
}

#[test]
fn esp_standalone_and_embedded_sdk_have_different_store_budgets() {
    let standalone = support::open_store(
        StoreBackendConfig::embedded(ProfileId::EspStandaloneMemory)
            .expect("esp standalone memory should accept embedded store"),
    )
    .expect("open standalone store");
    let embedded = support::open_store(
        StoreBackendConfig::embedded(ProfileId::EspEmbeddedSdk)
            .expect("esp embedded sdk should accept embedded store"),
    )
    .expect("open embedded sdk store");

    assert_eq!(standalone.config().backend(), StoreBackendKind::Embedded);
    assert_eq!(
        standalone.config().memory_system_kind(),
        MemorySystemKind::Standalone
    );
    assert_eq!(
        embedded.config().memory_system_kind(),
        MemorySystemKind::SdkEmbedded
    );

    assert!(standalone.capacity().event_log_max_items > embedded.capacity().event_log_max_items);
    assert!(standalone.capacity().snapshot_max_bytes > embedded.capacity().snapshot_max_bytes);
    assert!(standalone.capacity().kv_max_entries > embedded.capacity().kv_max_entries);
}

#[test]
fn embedded_persistent_backend_accepts_normalized_flash_root_and_rejects_bad_paths() {
    let mount = temp_root("esp-flash").join("bm");
    let persistent = StoreBackendConfig::embedded_persistent(&mount, ProfileId::EspEmbeddedSdk)
        .expect("esp embedded sdk should accept persistent flash root");
    assert_eq!(persistent.backend(), StoreBackendKind::Embedded);
    assert_eq!(persistent.data_path(), Some(mount.as_path()));

    let via_dispatch = StoreBackendConfig::for_backend(
        StoreBackendKind::Embedded,
        Some(mount.clone()),
        ProfileId::EspStandaloneMemory,
    )
    .expect("for_backend should route embedded + path to embedded_persistent");
    assert_eq!(via_dispatch.data_path(), Some(mount.as_path()));

    let rel_err = StoreBackendConfig::embedded_persistent("relative/bm", ProfileId::EspEmbeddedSdk)
        .expect_err("relative flash path must be rejected");
    assert_eq!(rel_err.stage(), "store_backend_config");

    let parent_err = StoreBackendConfig::embedded_persistent(
        mount.join("..").join("bm"),
        ProfileId::EspEmbeddedSdk,
    )
    .expect_err("non-normalized flash path with .. must be rejected");
    assert_eq!(parent_err.stage(), "store_backend_config");

    let in_mem_err = StoreBackendConfig::for_backend(
        StoreBackendKind::InMemory,
        Some(mount),
        ProfileId::EspEmbeddedSdk,
    )
    .expect_err("in-memory backend must still reject data_path");
    assert_eq!(in_mem_err.stage(), "store_backend_config");
}
