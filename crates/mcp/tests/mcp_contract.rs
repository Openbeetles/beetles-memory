use bm_adapter::AdapterOperation;
use bm_mcp::{resource_specs, tool_specs};

#[test]
fn tool_schema_maps_to_adapter_commands_not_memory_planes() {
    let tools = tool_specs();
    assert_eq!(
        tools.iter().map(|tool| tool.name).collect::<Vec<_>>(),
        vec![
            "memory_capabilities",
            "list_conversations",
            "query_transcript_timeline",
            "search_transcripts",
            "compact_conversation",
            "memory_recall",
            "memory_project",
            "memory_inspect",
            "memory_replay",
            "memory_write_candidate",
            "memory_long_term_list",
            "memory_long_term_detail",
            "memory_long_term_mutate",
            "memory_long_term_policy",
            "memory_long_term_policy_list",
            "memory_long_term_policy_detail",
            "memory_evidence_document_list",
            "memory_evidence_document_replace_logical",
            "memory_transcript_attr_write",
        ]
    );
    assert!(tools
        .iter()
        .any(|tool| tool.name == "memory_recall" && tool.operation == AdapterOperation::Recall));
    assert!(tools
        .iter()
        .any(|tool| tool.name == "memory_project" && tool.operation == AdapterOperation::Project));
    assert!(
        !tools.iter().any(|tool| tool.name == "memory_finalize_turn"
            || tool.operation == AdapterOperation::FinalizeTurn),
        "MCP must never expose direct turn finalization to hosted models"
    );
    assert!(tools.iter().any(|tool| {
        tool.name == "memory_long_term_list" && tool.operation == AdapterOperation::LongTermList
    }));
    assert!(tools.iter().any(|tool| {
        tool.name == "memory_long_term_mutate" && tool.operation == AdapterOperation::LongTermMutate
    }));
    assert!(tools.iter().any(|tool| {
        tool.name == "memory_long_term_policy" && tool.operation == AdapterOperation::LongTermPolicy
    }));
    for (name, operation) in [
        (
            "memory_long_term_policy_list",
            AdapterOperation::LongTermPolicyList,
        ),
        (
            "memory_long_term_policy_detail",
            AdapterOperation::LongTermPolicyDetail,
        ),
        (
            "memory_evidence_document_list",
            AdapterOperation::EvidenceDocumentList,
        ),
        (
            "memory_evidence_document_replace_logical",
            AdapterOperation::EvidenceDocumentReplaceLogical,
        ),
    ] {
        assert!(tools
            .iter()
            .any(|tool| tool.name == name && tool.operation == operation));
    }
    assert!(tools.iter().any(|tool| {
        tool.name == "memory_transcript_attr_write"
            && tool.operation == AdapterOperation::TranscriptAttrWrite
            && tool.schema_fields.contains(&"attrs".to_string())
    }));
    for tool in tools {
        assert!(!tool.schema_fields.contains(&"plane".to_string()));
        assert!(!tool.schema_fields.contains(&"store_schema".to_string()));
    }
}

#[test]
fn tool_results_forbid_private_raw_material() {
    for tool in tool_specs() {
        assert!(!tool.private_raw_allowed);
    }
}

#[test]
fn transcript_attr_mcp_tool_schema_is_declared_as_thin_adapter_operation() {
    let tool = tool_specs()
        .into_iter()
        .find(|tool| tool.name == "memory_transcript_attr_write")
        .expect("transcript attr MCP tool");

    assert_eq!(tool.operation, AdapterOperation::TranscriptAttrWrite);
    assert!(tool.schema_fields.contains(&"attrs".to_string()));
    assert!(tool.schema_fields.contains(&"memory_space_id".to_string()));
    assert!(!tool.private_raw_allowed);
}

#[test]
fn resource_schema_exposes_only_safe_memory_resources() {
    let resources = resource_specs();
    let uris = resources
        .iter()
        .map(|resource| resource.uri)
        .collect::<Vec<_>>();

    assert_eq!(
        uris,
        vec![
            "memory://profile",
            "memory://scope",
            "memory://projection-preview"
        ]
    );
    for resource in resources {
        assert!(!resource.private_raw_allowed);
        assert!(!resource.uri.contains("raw"));
        assert!(!resource.name.contains("raw"));
    }
}

#[test]
fn write_candidate_tool_schema_discovers_the_typed_adapter_write_variants() {
    let tools = tool_specs();
    let write = tools
        .iter()
        .find(|tool| tool.name == "memory_write_candidate")
        .expect("memory_write_candidate tool");

    assert_eq!(
        write.schema_fields,
        ["kind", "candidates", "extraction", "mutations"]
    );
}

#[test]
fn every_mcp_tool_is_backed_by_governed_adapter_schema_and_decodes_round_trip() {
    use bm_adapter::{decode_json_adapter_command, governed_adapter_json_command_schema};
    use serde_json::json;

    let tools = tool_specs();
    assert_eq!(tools.len(), 19);
    for tool in &tools {
        let schema = governed_adapter_json_command_schema(tool.operation)
            .unwrap_or_else(|| panic!("tool {} must have governed adapter schema", tool.name));
        assert_eq!(
            tool.schema_fields,
            schema
                .field_names
                .iter()
                .map(|field| (*field).to_string())
                .collect::<Vec<_>>(),
            "schema_fields mismatch for {}",
            tool.name
        );
    }

    // Verify all 4 previously broken schemas + inspect/replay/capabilities decode round-trip.
    for (op, valid_json) in [
        (AdapterOperation::Capabilities, "{}"),
        (
            AdapterOperation::Inspect,
            r#"{"query":"release","system_max_len":1024,"pressure":"normal"}"#,
        ),
        (
            AdapterOperation::Replay,
            r#"{"chat_id":"chat-1","limit":4}"#,
        ),
        (
            AdapterOperation::LongTermList,
            r#"{"query":{},"cursor":null,"limit":10,"view":"host_ui"}"#,
        ),
        (
            AdapterOperation::LongTermDetail,
            r#"{"target":{"record_id":"rec-1"},"view":"operator"}"#,
        ),
        (
            AdapterOperation::LongTermMutate,
            r#"{"operation":{"delete":{"target":{"record_id":"rec-1"}}},"reason":"audit","dry_run":true}"#,
        ),
        (
            AdapterOperation::TranscriptAttrWrite,
            r#"{"memory_space_id":"ms-1","channel_id":"ch-1","conversation_id":"cv-1","attrs":[],"idempotency_key":"idem-1","dry_run":true}"#,
        ),
    ] {
        decode_json_adapter_command(op, valid_json).unwrap_or_else(|err| {
            panic!("operation {:?} failed valid round-trip decode: {err}", op)
        });
    }

    // Negative: LongTermList/LongTermDetail view must reject transcript "model_context" & null.
    for op in [
        AdapterOperation::LongTermList,
        AdapterOperation::LongTermDetail,
    ] {
        let schema = governed_adapter_json_command_schema(op).expect("schema");
        assert_eq!(
            schema.input_schema["properties"]["view"]["enum"],
            json!(["host_ui", "operator", "raw_owner"])
        );
    }
    assert!(decode_json_adapter_command(
        AdapterOperation::LongTermList,
        r#"{"view":"model_context"}"#
    )
    .is_err());
    assert!(
        decode_json_adapter_command(AdapterOperation::LongTermList, r#"{"view":null}"#).is_err()
    );
}
