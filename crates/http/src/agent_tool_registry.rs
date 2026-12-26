use bm_entry::{percent_decode_path_segment, EntryRuntime, EntryRuntimeBudgetLease};
use bm_sdk::AgentToolRegistrySnapshot;
use serde_json::json;

use crate::{
    json_response, not_found, parse_console_json, route_pattern_matches, trim_suffix_path,
    HttpMethod, HttpRuntimeRequest, HttpRuntimeResponse,
};

pub(crate) fn handle_agent_tool_registry_request(
    runtime: &EntryRuntime,
    request: HttpRuntimeRequest,
    route_path: String,
    lease: &EntryRuntimeBudgetLease,
) -> bm_sdk::Result<HttpRuntimeResponse> {
    let budget_report = lease.report();
    runtime.execute_with_budget_lease(lease, || {
        if runtime.runtime_budget() != *budget_report {
            return Err(bm_sdk::Error::config(
                "http_runtime_budget",
                "agent_tool_registry_budget_lease_identity_mismatch",
            ));
        }
        match (request.method, route_path.as_str()) {
            (HttpMethod::Get, "/agent-tool-registries") => {
                let registries = runtime.agent_tool_registries();
                Ok(json_response(
                    200,
                    json!({
                        "status": "accepted",
                        "registries": registries,
                        "report": runtime.agent_tool_registry_report()?,
                    }),
                ))
            }
            (HttpMethod::Get, path)
                if route_pattern_matches("/agent-tool-registries/{id}", path) =>
            {
                let registry_id =
                    percent_decode_path_segment(trim_suffix_path(path, "/agent-tool-registries/"));
                match runtime.agent_tool_registry(&registry_id) {
                    Some(registry) => Ok(json_response(
                        200,
                        json!({
                            "status": "accepted",
                            "registry": registry,
                            "report": runtime.agent_tool_registry_report()?,
                        }),
                    )),
                    None => Ok(not_found("agent tool registry not found")),
                }
            }
            (HttpMethod::Put, path)
                if route_pattern_matches("/agent-tool-registries/{id}", path) =>
            {
                let registry_id =
                    percent_decode_path_segment(trim_suffix_path(path, "/agent-tool-registries/"));
                let registry: AgentToolRegistrySnapshot = parse_console_json(&request.body)?;
                if registry.registry_id != registry_id {
                    return Ok(json_response(
                        422,
                        json!({
                            "status": "rejected",
                            "error_key": "RuntimeRejected",
                            "reason": "agent tool registry path id does not match payload registry_id",
                        }),
                    ));
                }
                Ok(json_response(
                    200,
                    json!({
                        "status": "accepted",
                        "registry": registry,
                        "report": runtime.upsert_agent_tool_registry(registry)?,
                    }),
                ))
            }
            (HttpMethod::Delete, path)
                if route_pattern_matches("/agent-tool-registries/{id}", path) =>
            {
                let registry_id =
                    percent_decode_path_segment(trim_suffix_path(path, "/agent-tool-registries/"));
                match runtime.delete_agent_tool_registry(&registry_id)? {
                    Some(report) => Ok(json_response(
                        200,
                        json!({
                            "status": "accepted",
                            "deleted": registry_id,
                            "report": report,
                        }),
                    )),
                    None => Ok(not_found("agent tool registry not found")),
                }
            }
            _ if route_path == "/agent-tool-registries"
                || route_pattern_matches("/agent-tool-registries/{id}", &route_path) =>
            {
                Ok(json_response(
                    405,
                    json!({
                        "status": "rejected",
                        "error_key": "UnsupportedOperation",
                        "reason": "agent tool registry method is not allowed for route",
                    }),
                ))
            }
            _ => Ok(not_found("agent tool registry route not found")),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::handle_agent_tool_registry_request;
    use crate::HttpRuntimeRequest;
    use bm_entry::{
        EntryAuthConfig, EntryIdempotencyConfig, EntryIdentity, EntryRuntime, EntryRuntimeConfig,
        EntryScope, EntryTransportConfig,
    };
    use bm_sdk::{MemoryCapabilityPolicy, MemoryPrivacyPolicy, ProfileId, StoreBackendConfig};

    fn test_runtime(owner_id: &str) -> EntryRuntime {
        let mut capability = MemoryCapabilityPolicy::strict_profile();
        capability.communication_adapter_enabled = true;
        #[cfg(target_os = "macos")]
        let profile = ProfileId::DesktopMacosStandaloneMemory;
        #[cfg(target_os = "linux")]
        let profile = ProfileId::ServerLinuxMemoryGateway;
        #[cfg(target_os = "windows")]
        let profile = ProfileId::DesktopWindowsEmbeddedSdk;
        let mut transports = EntryTransportConfig::all_disabled();
        transports.http_server = true;
        EntryRuntime::open(EntryRuntimeConfig {
            identity: EntryIdentity {
                agent_id: "agent-registry-lease".to_string(),
                owner_id: owner_id.to_string(),
            },
            scope: EntryScope {
                conversation_id: None,
                channel: "http".to_string(),
                chat_id: "chat-1".to_string(),
            },
            store: StoreBackendConfig::in_memory(profile)
                .expect("store config")
                .with_fsync(false),
            transports,
            auth: EntryAuthConfig::disabled_for_local(),
            idempotency: EntryIdempotencyConfig { max_keys: 16 },
            privacy: MemoryPrivacyPolicy::standard_private_boundary(),
            capability,
        })
        .expect("entry runtime")
    }

    #[test]
    fn agent_tool_registry_handler_accepts_matching_lease_and_rejects_mismatched_lease() {
        let runtime_a = test_runtime("owner-a");
        let runtime_b = test_runtime("owner-b");
        let lease_a = runtime_a.acquire_budget_lease().expect("lease a");
        let lease_b = runtime_b.acquire_budget_lease().expect("lease b");

        let ok = handle_agent_tool_registry_request(
            &runtime_a,
            HttpRuntimeRequest::get("/agent-tool-registries"),
            "/agent-tool-registries".to_string(),
            &lease_a,
        )
        .expect("matching lease must succeed");
        assert_eq!(ok.status_code, 200);

        let err = handle_agent_tool_registry_request(
            &runtime_a,
            HttpRuntimeRequest::get("/agent-tool-registries"),
            "/agent-tool-registries".to_string(),
            &lease_b,
        )
        .expect_err("foreign runtime budget lease must fail closed");
        assert_eq!(err.stage(), "runtime_budget_lease");
    }
}
