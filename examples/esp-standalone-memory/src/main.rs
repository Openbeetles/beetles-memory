use bm_adapter::{AdapterCommand, AdapterOperation};
use bm_entry::{
    EntryAuthConfig, EntryIdempotencyConfig, EntryIdentity, EntryLocalTransport, EntryRuntime,
    EntryRuntimeConfig, EntryScope, EntryTransportConfig, EntryTransportContext,
};
use bm_sdk::{
    MemoryCapabilityPolicy, MemoryPrivacyPolicy, MemoryRecallRequest, ProfileId, StoreBackendConfig,
};

fn main() -> bm_sdk::Result<()> {
    let mut capability = MemoryCapabilityPolicy::strict_profile();
    capability.communication_adapter_enabled = true;
    let runtime = EntryRuntime::open(EntryRuntimeConfig {
        identity: EntryIdentity {
            agent_id: "esp-memory-agent".to_string(),
            owner_id: "owner-default".to_string(),
        },
        scope: EntryScope {
            conversation_id: None,
            channel: "device".to_string(),
            chat_id: "chat-1".to_string(),
        },
        store: StoreBackendConfig::in_memory(ProfileId::EspStandaloneMemory)?.with_fsync(false),
        transports: EntryTransportConfig::all_enabled(),
        auth: EntryAuthConfig::disabled_for_local(),
        idempotency: EntryIdempotencyConfig { max_keys: 16 },
        privacy: MemoryPrivacyPolicy::standard_private_boundary(),
        capability,
    })?;

    assert!(runtime.capability().wss_client.visible);
    assert!(!runtime.capability().http_server.visible);
    let mut session =
        bm_wss::WssRuntimeSession::for_local_in_process(&runtime, "device", "operator");
    let subscription =
        session.handle_frame(bm_wss::WssRuntimeFrame::subscribe("subscribe.projection"))?;
    assert_eq!(subscription.kind, "event.lifecycle");
    assert!(!subscription.private_raw_allowed);

    let recall = runtime.handle(
        context(&runtime, AdapterOperation::Recall, "idem-esp-recall"),
        AdapterCommand::Recall(MemoryRecallRequest {
            temporal_operation: bm_sdk::MemoryRecallTemporalOperation::Current,
            query: "compact entry".to_string(),
            limit: 2,
            structured_query_facets: Vec::new(),
            tool_registry_refs: Vec::new(),
        }),
    )?;
    assert_eq!(recall.status.as_str(), "accepted");
    println!("esp-standalone-memory entry smoke passed");
    Ok(())
}

fn context(
    runtime: &EntryRuntime,
    operation: AdapterOperation,
    idempotency_key: &str,
) -> EntryTransportContext {
    EntryTransportContext::new(
        format!("esp-standalone-{operation:?}"),
        bm_adapter::TransportKind::Cli,
        bm_adapter::TransportMode::InProcess,
        operation,
        "esp-standalone",
        "local_cli",
        idempotency_key,
        format!("audit-esp-standalone-{operation:?}"),
        runtime.authenticate_local_transport(EntryLocalTransport::InProcess, "operator"),
    )
}
