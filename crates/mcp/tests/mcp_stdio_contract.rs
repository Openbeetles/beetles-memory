#![cfg(feature = "server-stdio")]

mod support;

use std::io::Cursor;

use bm_entry::{
    EntryAuthConfig, EntryIdempotencyConfig, EntryIdentity, EntryRuntime, EntryRuntimeConfig,
    EntryScope, EntryTransportConfig,
};
use bm_mcp::{serve_mcp_stdio_once, McpToolServer};
use bm_sdk::{MemoryCapabilityPolicy, MemoryPrivacyPolicy, StoreBackendConfig};
use serde_json::Value;

fn runtime() -> EntryRuntime {
    let mut capability = MemoryCapabilityPolicy::strict_profile();
    capability.communication_adapter_enabled = true;
    EntryRuntime::open(EntryRuntimeConfig {
        identity: EntryIdentity {
            agent_id: "mcp-stdio-agent".to_string(),
            owner_id: "owner-default".to_string(),
        },
        scope: EntryScope {
            conversation_id: None,
            channel: "mcp-stdio".to_string(),
            chat_id: "chat-1".to_string(),
        },
        store: StoreBackendConfig::in_memory(support::native_runtime_profile())
            .expect("store config")
            .with_fsync(false),
        transports: EntryTransportConfig::all_enabled(),
        auth: EntryAuthConfig::disabled_for_local(),
        idempotency: EntryIdempotencyConfig { max_keys: 64 },
        privacy: MemoryPrivacyPolicy::standard_private_boundary(),
        capability,
    })
    .expect("entry runtime")
}

#[test]
fn stdio_json_rpc_tool_call_dispatches_through_entry_runtime() {
    let runtime = runtime();
    let server = McpToolServer::new("mcp-stdio", "mcp-stdio-client");
    let input = br#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"memory_capabilities","arguments":{}}}
"#;
    let mut reader = Cursor::new(input.as_slice());
    let mut writer = Vec::new();

    serve_mcp_stdio_once(&server, &runtime, &mut reader, &mut writer).expect("serve stdio once");

    let output = String::from_utf8(writer).expect("utf8 output");
    assert!(output.contains(r#""jsonrpc":"2.0""#), "{output}");
    assert!(output.contains(r#""id":1"#), "{output}");
    let body: Value = serde_json::from_str(output.trim()).expect("json rpc response");
    assert!(body
        .pointer("/_meta/runtimeBudgetReportId")
        .and_then(Value::as_str)
        .is_some_and(|value| value.starts_with("rtb-v2-")));
    assert_eq!(
        body.pointer("/result/structuredContent/status")
            .and_then(Value::as_str),
        Some("accepted")
    );
    assert_eq!(
        body.pointer("/result/content/0/type")
            .and_then(Value::as_str),
        Some("text")
    );
    assert!(output.contains(r#""profile""#), "{output}");
}

#[test]
fn stdio_json_rpc_resources_read_returns_safe_content() {
    let runtime = runtime();
    let server = McpToolServer::new("mcp-stdio-resource", "mcp-stdio-client");
    let input =
        br#"{"jsonrpc":"2.0","id":2,"method":"resources/read","params":{"uri":"memory://scope"}}
"#;
    let mut reader = Cursor::new(input.as_slice());
    let mut writer = Vec::new();

    serve_mcp_stdio_once(&server, &runtime, &mut reader, &mut writer).expect("serve stdio once");

    let output = String::from_utf8(writer).expect("utf8 output");
    assert!(output.contains(r#""jsonrpc":"2.0""#), "{output}");
    assert!(output.contains(r#""id":2"#), "{output}");
    assert!(output.contains(r#""uri":"memory://scope""#), "{output}");
    let body: Value = serde_json::from_str(output.trim()).expect("json rpc response");
    assert_eq!(
        body.pointer("/result/contents/0/_meta/private_raw_allowed")
            .and_then(Value::as_bool),
        Some(false)
    );
    assert!(!output.contains("store_schema"), "{output}");
}

#[test]
fn stdio_json_rpc_initialize_uses_mcp_lifecycle_shape() {
    let runtime = runtime();
    let server = McpToolServer::new("mcp-stdio-init", "mcp-stdio-client");
    let input = br#"{"jsonrpc":"2.0","id":"init-stdio","method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"stdio-contract","version":"1.0.0"}}}
"#;
    let mut reader = Cursor::new(input.as_slice());
    let mut writer = Vec::new();

    serve_mcp_stdio_once(&server, &runtime, &mut reader, &mut writer).expect("serve stdio once");

    let output = String::from_utf8(writer).expect("utf8 output");
    let body: Value = serde_json::from_str(output.trim()).expect("json rpc response");
    assert_eq!(
        body.pointer("/result/protocolVersion")
            .and_then(Value::as_str),
        Some("2025-11-25")
    );
    assert!(
        body.pointer("/result/capabilities/tools").is_some(),
        "{body}"
    );
    assert!(
        body.pointer("/result/capabilities/resources").is_some(),
        "{body}"
    );
}

#[test]
fn project_schema_comes_from_governed_adapter_owner_and_inspect_remains_strict() {
    let runtime = runtime();
    let server = McpToolServer::new("mcp-stdio-schema", "mcp-stdio-client");
    let input = br#"{"jsonrpc":"2.0","id":3,"method":"tools/list"}
"#;
    let mut reader = Cursor::new(input.as_slice());
    let mut writer = Vec::new();

    serve_mcp_stdio_once(&server, &runtime, &mut reader, &mut writer).expect("tools/list");
    let body: Value = serde_json::from_slice(&writer).expect("tools/list response");
    let tools = body
        .pointer("/result/tools")
        .and_then(Value::as_array)
        .expect("tools");
    let project = tools
        .iter()
        .find(|tool| tool["name"] == "memory_project")
        .expect("memory_project");
    assert_eq!(
        project.pointer("/inputSchema/required"),
        Some(&serde_json::json!([
            "binding",
            "temporal_operation",
            "user_query",
            "system_max_len"
        ]))
    );
    assert!(project
        .pointer("/inputSchema/properties/temporal_operation")
        .is_some());
    assert!(project.pointer("/inputSchema/properties/query").is_none());
    let inspect = tools
        .iter()
        .find(|tool| tool["name"] == "memory_inspect")
        .expect("memory_inspect");
    assert_eq!(
        inspect.pointer("/inputSchema/required"),
        Some(&serde_json::json!(["query", "system_max_len"]))
    );
    for tool in [project, inspect] {
        assert_eq!(
            tool.pointer("/inputSchema/additionalProperties")
                .and_then(Value::as_bool),
            Some(false)
        );
    }

    let missing_bound = McpToolServer::new("mcp-typed-decode", "mcp-stdio-client")
        .call(
            &runtime,
            bm_mcp::McpToolCall::json("memory_inspect", r#"{"query":"release"}"#),
        )
        .expect_err("typed decoder must require system_max_len");
    assert_eq!(missing_bound.stage(), "adapter_json_command");
}

#[test]
fn stdio_json_rpc_initialized_notification_writes_no_stdout() {
    let runtime = runtime();
    let server = McpToolServer::new("mcp-stdio-notification", "mcp-stdio-client");
    let input = br#"{"jsonrpc":"2.0","method":"notifications/initialized"}
"#;
    let mut reader = Cursor::new(input.as_slice());
    let mut writer = Vec::new();

    serve_mcp_stdio_once(&server, &runtime, &mut reader, &mut writer).expect("serve stdio once");

    assert!(writer.is_empty(), "notification wrote stdout");
}

#[test]
fn stdio_rejects_stream_without_newline_before_copying_past_budget() {
    let runtime = runtime();
    let server = McpToolServer::new("mcp-stdio-bounded", "mcp-stdio-client");
    let max_bytes = runtime.runtime_budget().adapter_budget.http_body_max_bytes;
    let mut reader = Cursor::new(vec![b'x'; max_bytes + 1]);
    let mut writer = Vec::new();

    let error = serve_mcp_stdio_once(&server, &runtime, &mut reader, &mut writer)
        .expect_err("oversized unterminated request must fail closed");

    assert_eq!(error.stage(), "mcp_stdio_read");
    assert!(error.to_string().contains("exceeds pinned"));
    assert!(writer.is_empty());
}

#[test]
fn stdio_accepts_request_at_exact_body_budget() {
    let runtime = runtime();
    let server = McpToolServer::new("mcp-stdio-exact-boundary", "mcp-stdio-client");
    let max_bytes = runtime.runtime_budget().adapter_budget.http_body_max_bytes;
    let base = br#"{"jsonrpc":"2.0","id":9,"method":"ping"}"#;
    assert!(base.len() <= max_bytes);
    let mut input = base.to_vec();
    input.resize(max_bytes, b' ');
    input.push(b'\n');
    let mut reader = Cursor::new(input);
    let mut writer = Vec::new();

    serve_mcp_stdio_once(&server, &runtime, &mut reader, &mut writer)
        .expect("exact boundary request");

    assert!(!writer.is_empty());
}

#[test]
fn stdio_json_rpc_flushes_writer_after_response() {
    struct FlushTrackingWriter {
        bytes: Vec<u8>,
        flush_count: usize,
    }

    impl std::io::Write for FlushTrackingWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.bytes.extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            self.flush_count += 1;
            Ok(())
        }
    }

    let runtime = runtime();
    let server = McpToolServer::new("mcp-stdio-flush", "mcp-stdio-client");
    let input = br#"{"jsonrpc":"2.0","id":10,"method":"ping"}
"#;
    let mut reader = Cursor::new(input.as_slice());
    let mut writer = FlushTrackingWriter {
        bytes: Vec::new(),
        flush_count: 0,
    };

    serve_mcp_stdio_once(&server, &runtime, &mut reader, &mut writer).expect("serve stdio once");

    assert!(!writer.bytes.is_empty());
    assert_eq!(writer.flush_count, 1);
}

#[test]
fn stdio_tools_list_publishes_governed_schemas_and_preserves_long_term_view() {
    let runtime = runtime();
    let server = McpToolServer::new("mcp-tools-list-governed", "mcp-stdio-client");
    let input = br#"{"jsonrpc":"2.0","id":11,"method":"tools/list","params":{}}
"#;
    let mut reader = Cursor::new(input.as_slice());
    let mut writer = Vec::new();

    serve_mcp_stdio_once(&server, &runtime, &mut reader, &mut writer).expect("tools/list");
    let response: Value = serde_json::from_slice(&writer).expect("jsonrpc response");
    let tools = response
        .pointer("/result/tools")
        .and_then(Value::as_array)
        .expect("tools array");

    assert!(!tools.is_empty());
    for tool in tools {
        let name = tool["name"].as_str().expect("tool name");
        let desc = tool["description"].as_str().expect("tool description");
        assert!(
            !desc.contains("memory_finalize_turn"),
            "tool {name} description must not mention forbidden memory_finalize_turn"
        );
        assert_ne!(
            desc, "Beetle Memory MCP tool.",
            "tool {name} must have an explicit English description"
        );
    }

    let find_tool = |name: &str| {
        tools
            .iter()
            .find(|tool| tool["name"] == name)
            .unwrap_or_else(|| panic!("missing tool {name}"))
    };

    let lt_list = find_tool("memory_long_term_list");
    assert_eq!(
        lt_list.pointer("/inputSchema/properties/query/type"),
        Some(&serde_json::json!("object"))
    );
    assert_eq!(
        lt_list.pointer("/inputSchema/required"),
        Some(&serde_json::json!([]))
    );
    assert_eq!(
        lt_list.pointer("/inputSchema/properties/view/enum"),
        Some(&serde_json::json!(["host_ui", "operator", "raw_owner"]))
    );

    let lt_detail = find_tool("memory_long_term_detail");
    assert_eq!(
        lt_detail.pointer("/inputSchema/properties/target/type"),
        Some(&serde_json::json!("object"))
    );
    assert_eq!(
        lt_detail.pointer("/inputSchema/properties/view/enum"),
        Some(&serde_json::json!(["host_ui", "operator", "raw_owner"]))
    );

    let lt_mutate = find_tool("memory_long_term_mutate");
    assert_eq!(
        lt_mutate.pointer("/inputSchema/properties/operation/type"),
        Some(&serde_json::json!("object"))
    );
    assert_eq!(
        lt_mutate.pointer("/inputSchema/properties/dry_run/type"),
        Some(&serde_json::json!("boolean"))
    );
    assert_eq!(
        lt_mutate.pointer("/inputSchema/required"),
        Some(&serde_json::json!(["operation", "reason"]))
    );

    let attr_write = find_tool("memory_transcript_attr_write");
    assert_eq!(
        attr_write.pointer("/inputSchema/properties/attrs/type"),
        Some(&serde_json::json!("array"))
    );
    assert_eq!(
        attr_write.pointer("/inputSchema/properties/dry_run/type"),
        Some(&serde_json::json!("boolean"))
    );
    assert_eq!(
        attr_write.pointer("/inputSchema/required"),
        Some(&serde_json::json!([
            "memory_space_id",
            "channel_id",
            "conversation_id"
        ]))
    );

    for transcript_tool in [
        "list_conversations",
        "query_transcript_timeline",
        "search_transcripts",
    ] {
        let tool = find_tool(transcript_tool);
        assert_eq!(
            tool.pointer("/inputSchema/properties/view/enum"),
            Some(&serde_json::json!(["model_context", null]))
        );
    }

    let unknown_err = server
        .call(
            &runtime,
            bm_mcp::McpToolCall::json(
                "memory_inspect",
                r#"{"query":"release","system_max_len":512,"unknown":1}"#,
            ),
        )
        .expect_err("unknown field must be rejected");
    assert_eq!(unknown_err.stage(), "adapter_json_command");
}

#[test]
fn stdio_resources_read_internal_error_writes_json_rpc_32603_and_continues_loop() {
    let runtime = runtime();
    let server = McpToolServer::new("", "mcp-stdio-client");
    let input = concat!(
        r#"{"jsonrpc":"2.0","id":"res-err-stdio","method":"resources/read","params":{"uri":"memory://projection-preview"}}"#,
        "\n",
        r#"{"jsonrpc":"2.0","id":"after-err","method":"ping"}"#,
        "\n"
    );
    let mut reader = Cursor::new(input.as_bytes());
    let mut writer = Vec::new();

    bm_mcp::serve_mcp_stdio(&server, &runtime, &mut reader, &mut writer)
        .expect("stdio loop must survive resources/read internal error");

    let text = String::from_utf8(writer).expect("utf8 stdout");
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 2, "expected 2 JSON-RPC responses, got: {text}");
    let first: serde_json::Value = serde_json::from_str(lines[0]).expect("first json");
    assert_eq!(first["id"], "res-err-stdio");
    assert_eq!(first["error"]["code"], -32603);
    assert!(
        first["error"]["message"]
            .as_str()
            .is_some_and(|m| m.contains("resource read failed at stage mcp_request_identity")),
        "{first}"
    );
    assert!(
        first["_meta"]["runtimeBudgetReportId"]
            .as_str()
            .is_some_and(|id| id.starts_with("rtb-v2-")),
        "{first}"
    );
    let second: serde_json::Value = serde_json::from_str(lines[1]).expect("second json");
    assert_eq!(second["id"], "after-err");
    assert!(second.get("result").is_some(), "{second}");
}
