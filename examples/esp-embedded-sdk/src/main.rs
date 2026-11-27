use std::sync::Arc;

use bm_sdk::{
    IngressKind, LlmClient, LlmHttpClient, LlmResponse, MemoryIdentity, MemoryMaintenanceRequest,
    MemoryProjectionRequest, MemoryRecallRequest, MemoryRuntime, MemoryScope, MemoryStoreHandle,
    Message, PressureLevel, ProceduralProjectionBindingV1, ProfileId, ResponseBody,
    RuntimeLifecycleModeInput, RuntimeResourceObservation, RuntimeResourceProbe, StopReason,
    StoreBackendConfig, ToolChoicePolicy, ToolSpec,
};

struct HostEspFirmwareProbe;
impl RuntimeResourceProbe for HostEspFirmwareProbe {
    fn probe(&self, now_secs: u64) -> bm_sdk::Result<RuntimeResourceObservation> {
        Ok(RuntimeResourceObservation {
            observed_at_unix_secs: now_secs,
            ttl_ms: 30_000,
            stale: false,
            pressure: PressureLevel::Normal,
            available_parallelism: Some(1),
            memory_total_bytes: None,
            memory_available_bytes: None,
            internal_heap_free_bytes: Some(180 * 1024),
            internal_heap_minimum_free_bytes: Some(140 * 1024),
            internal_heap_largest_block_bytes: Some(128 * 1024),
            psram_total_bytes: Some(8 * 1024 * 1024),
            psram_free_bytes: Some(6 * 1024 * 1024),
            psram_largest_block_bytes: Some(4 * 1024 * 1024),
            storage_total_bytes: Some(8 * 1024 * 1024),
            storage_available_bytes: Some(7 * 1024 * 1024),
            unavailable_reason: None,
            unavailable_detail: None,
        })
    }
}

struct HostEspHttpAdapter;
impl LlmHttpClient for HostEspHttpAdapter {
    fn do_post(
        &mut self,
        _url: &str,
        _headers: &[(&str, &str)],
        _body: &[u8],
    ) -> bm_sdk::Result<(u16, ResponseBody)> {
        Ok((200, ResponseBody::Heap(Vec::new())))
    }
}

struct HostEspLlmAdapter;
impl LlmClient for HostEspLlmAdapter {
    fn chat(
        &self,
        _http: &mut dyn LlmHttpClient,
        _system: &str,
        _messages: &[Message],
        _tools: Option<&[ToolSpec]>,
        _tool_choice: ToolChoicePolicy,
    ) -> bm_sdk::Result<LlmResponse> {
        Ok(LlmResponse {
            content: "null".to_string(),
            tool_calls: None,
            stop_reason: StopReason::EndTurn,
        })
    }
}

fn main() -> bm_sdk::Result<()> {
    let profile = ProfileId::EspEmbeddedSdk;
    let flash_mount =
        std::env::temp_dir().join(format!("bm-esp-sdk-example-{}", std::process::id()));
    let store_root = flash_mount.join("bm");
    {
        let store = MemoryStoreHandle::open_with_firmware_resource_probe(
            StoreBackendConfig::embedded_persistent(&store_root, profile)?,
            Arc::new(HostEspFirmwareProbe),
        )?;
        let runtime = MemoryRuntime::builder()
            .identity(MemoryIdentity::new("esp-host-agent", "owner-default")?)
            .scope(MemoryScope::new("device", "chat-1")?)
            .store(store)
            .build()?;
        smoke(&runtime)?;
    }
    let reopened = MemoryStoreHandle::open_with_firmware_resource_probe(
        StoreBackendConfig::embedded_persistent(&store_root, profile)?,
        Arc::new(HostEspFirmwareProbe),
    )?;
    let runtime = MemoryRuntime::builder()
        .identity(MemoryIdentity::new("esp-host-agent", "owner-default")?)
        .scope(MemoryScope::new("device", "chat-1")?)
        .store(reopened)
        .build()?;
    smoke(&runtime)?;
    let _ = std::fs::remove_dir_all(&flash_mount);
    println!("esp-embedded-sdk persistent smoke passed");
    Ok(())
}

fn smoke(runtime: &MemoryRuntime) -> bm_sdk::Result<()> {
    let recall = runtime.recall(MemoryRecallRequest {
        temporal_operation: bm_sdk::MemoryRecallTemporalOperation::Current,
        query: "host sdk".to_string(),
        limit: 2,
        structured_query_facets: Vec::new(),
        tool_registry_refs: Vec::new(),
    })?;
    assert_eq!(recall.query, "host sdk");
    let projection = runtime.project(MemoryProjectionRequest {
        binding: ProceduralProjectionBindingV1::Preview,
        temporal_operation: bm_sdk::MemoryRecallTemporalOperation::Current,
        user_query: "How should the ESP host call memory?".to_string(),
        system_max_len: 1024,
        recent_messages_limit: 2,
        pressure: PressureLevel::Normal,
        mode_input: RuntimeLifecycleModeInput::default(),
        structured_query_facets: Vec::new(),
        tool_registry_refs: Vec::new(),
    })?;
    assert!(projection.provider_payload().system_memory_block().len() <= 1024);
    let mut http = HostEspHttpAdapter;
    let llm = HostEspLlmAdapter;
    runtime.maintain(
        &mut http,
        &llm,
        MemoryMaintenanceRequest {
            ingress: IngressKind::User,
            user_content: "status".to_string(),
            reply_content: "ok".to_string(),
            tool_calls: 0,
            external_content_used: false,
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
        },
    )?;
    Ok(())
}
