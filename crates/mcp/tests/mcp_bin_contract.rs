#![cfg(feature = "server-stdio")]

use std::process::Command;

#[test]
fn bm_mcp_server_usage_is_structured_and_non_panicking() {
    let bin = env!("CARGO_BIN_EXE_bm-mcp-server");
    let output = Command::new(bin)
        .arg("--help")
        .output()
        .expect("run bm-mcp-server --help");

    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).expect("utf8 stdout");
    assert!(stdout.contains(r#""binary":"bm-mcp-server""#), "{stdout}");
    assert!(stdout.contains(r#""stdio""#), "{stdout}");
    assert!(stdout.contains(r#""http""#), "{stdout}");
    assert!(stdout.contains("127.0.0.1:8788"), "{stdout}");
    assert!(!stdout.contains("--store-file"), "{stdout}");
    assert!(stdout.contains("--store-sqlite"), "{stdout}");
    assert!(stdout.contains("BM_MEMORY_STORE_SQLITE"), "{stdout}");
    assert!(!stdout.contains("BM_MEMORY_STORE_FILE"), "{stdout}");
    assert!(!stdout.contains("panicked"), "{stdout}");
}

#[cfg(any(
    feature = "profile-desktop-macos-standalone-memory",
    feature = "profile-server-linux-memory-gateway"
))]
#[test]
fn mcp_stdio_uses_the_configured_sqlite_database() {
    use std::io::Write;
    use std::process::Stdio;
    use std::time::{SystemTime, UNIX_EPOCH};

    let (profile_flag, profile) = if cfg!(feature = "profile-desktop-macos-standalone-memory") {
        (
            "profile-desktop-macos-standalone-memory",
            bm_sdk::ProfileId::DesktopMacosStandaloneMemory,
        )
    } else {
        (
            "profile-server-linux-memory-gateway",
            bm_sdk::ProfileId::ServerLinuxMemoryGateway,
        )
    };
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!("bm-mcp-stdio-{}-{nonce}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let database = root.join("memory.sqlite3");
    let mut child = Command::new(env!("CARGO_BIN_EXE_bm-mcp-server"))
        .args(["stdio", "--profile", profile_flag])
        .env_remove("BM_MEMORY_PROFILE")
        .env_remove("BM_MEMORY_STORE_MEMORY")
        .env_remove("BM_MCP_BEARER_TOKEN")
        .env("BM_MEMORY_STORE_SQLITE", &database)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(
        child.stdin.take().unwrap(),
        "{}",
        serde_json::json!({"jsonrpc":"2.0","id":1,"method":"tools/list"})
    )
    .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let response: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(response["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tool| tool["name"] == "memory_project"));
    assert!(database.is_file());
    let store = bm_sdk::MemoryStoreHandle::open(
        bm_sdk::StoreBackendConfig::sqlite(&database, profile).unwrap(),
    )
    .unwrap();
    assert_eq!(store.open_report().backend, "sqlite");
    drop(store);
    std::fs::remove_dir_all(root).unwrap();
}
