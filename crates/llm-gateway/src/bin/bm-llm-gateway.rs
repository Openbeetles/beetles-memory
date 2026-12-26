#[cfg(all(
    not(test),
    not(any(
        feature = "profile-server-linux-memory-gateway",
        feature = "profile-desktop-macos-standalone-memory"
    ))
))]
compile_error!(
    "bm-llm-gateway executable requires exactly one production profile: profile-server-linux-memory-gateway or profile-desktop-macos-standalone-memory"
);

#[cfg(all(
    not(test),
    feature = "profile-server-linux-memory-gateway",
    feature = "profile-desktop-macos-standalone-memory"
))]
compile_error!("bm-llm-gateway executable accepts exactly one production profile");

#[cfg(all(
    not(test),
    feature = "profile-server-linux-memory-gateway",
    not(target_os = "linux")
))]
compile_error!("profile-server-linux-memory-gateway requires target_os=linux");

#[cfg(all(
    not(test),
    feature = "profile-desktop-macos-standalone-memory",
    not(target_os = "macos")
))]
compile_error!("profile-desktop-macos-standalone-memory requires target_os=macos");

use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::Arc;

use bm_llm_gateway::{
    serve_llm_gateway_http_accepted_stream_in_request, GatewayConfig, GatewayError,
    GatewayHttpConnectionHandler, GatewayHttpFront, GatewayHttpFrontConfig,
    GatewayHttpRequestBindings, GatewayProviderConfig, GatewayRuntime, ReqwestOllamaNativeUpstream,
    ReqwestOpenAiCompatibleUpstream,
};
use bm_sdk::StoreBackendConfig;
#[cfg(test)]
use bm_sdk::StoreBackendKind;

fn apply_bind_addr_env(config: &mut GatewayConfig) -> bm_llm_gateway::Result<()> {
    if let Ok(bind_addr) = std::env::var("BM_LLM_GATEWAY_BIND") {
        config.server.set_bind_addr(bind_addr)?;
    }
    Ok(())
}

fn apply_bearer_auth_env(config: &mut GatewayConfig) -> bm_llm_gateway::Result<()> {
    const TOKEN_ENV: &str = "BM_LLM_GATEWAY_BEARER_TOKEN";
    const PRINCIPAL_ENV: &str = "BM_LLM_GATEWAY_BEARER_PRINCIPAL_ID";
    const OWNER_ENV: &str = "BM_LLM_GATEWAY_BEARER_OWNER_ID";
    const CAPABILITIES_ENV: &str = "BM_LLM_GATEWAY_BEARER_CAPABILITIES";

    let raw_token = std::env::var_os(TOKEN_ENV);
    let raw_principal = std::env::var_os(PRINCIPAL_ENV);
    let raw_owner = std::env::var_os(OWNER_ENV);
    let raw_capabilities = std::env::var_os(CAPABILITIES_ENV);

    if raw_token.is_none()
        && raw_principal.is_none()
        && raw_owner.is_none()
        && raw_capabilities.is_none()
    {
        return Ok(());
    }

    let parse_required = |name: &str,
                          value: Option<std::ffi::OsString>|
     -> bm_llm_gateway::Result<String> {
        let os = value.ok_or_else(|| {
                GatewayError::invalid_config(format!(
                    "partial bearer auth env configuration: {name} is required when any BM_LLM_GATEWAY_BEARER_* variable is set"
                ))
            })?;
        let text = os
            .into_string()
            .map_err(|_| GatewayError::invalid_config(format!("{name} must be valid UTF-8")))?;
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err(GatewayError::invalid_config(format!(
                "{name} must not be empty or whitespace"
            )));
        }
        Ok(text)
    };

    let token = parse_required(TOKEN_ENV, raw_token)?;
    if token.trim() != token {
        return Err(GatewayError::invalid_config(format!(
            "{TOKEN_ENV} must not have leading or trailing whitespace"
        )));
    }
    let principal_id = parse_required(PRINCIPAL_ENV, raw_principal)?
        .trim()
        .to_string();
    let owner_id = parse_required(OWNER_ENV, raw_owner)?.trim().to_string();
    let capabilities_raw = parse_required(CAPABILITIES_ENV, raw_capabilities)?;

    let mut capabilities = Vec::new();
    for part in capabilities_raw.split(',') {
        let label = part.trim();
        if label.is_empty() {
            return Err(GatewayError::invalid_config(format!(
                "{CAPABILITIES_ENV} contains an empty capability entry"
            )));
        }
        let capability =
            bm_entry::EntryOperationCapability::from_str_label(label).ok_or_else(|| {
                GatewayError::invalid_config(format!(
                    "{CAPABILITIES_ENV} contains unknown capability: {label}"
                ))
            })?;
        capabilities.push(capability);
    }

    config.entry.auth = bm_entry::EntryAuthConfig::required_bearer_principal(
        token,
        bm_entry::EntryBearerPrincipal::new(principal_id, owner_id, capabilities),
    );
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut config = GatewayConfig::default_for_local_dev();
    apply_shared_memory_runtime_env(&mut config)?;
    apply_bind_addr_env(&mut config)?;
    apply_bearer_auth_env(&mut config)?;
    if let Ok(base_url) = std::env::var("BM_LLM_GATEWAY_OPENAI_BASE_URL") {
        let api_key_env = std::env::var("BM_LLM_GATEWAY_OPENAI_API_KEY_ENV").ok();
        config.providers.insert(
            config.default_provider.clone(),
            GatewayProviderConfig::openai_compatible(base_url, api_key_env.as_deref()),
        );
    }
    let ollama_base_url = std::env::var("BM_LLM_GATEWAY_OLLAMA_BASE_URL")
        .unwrap_or_else(|_| "http://127.0.0.1:11434/api".to_string());
    config.providers.insert(
        "ollama".to_string(),
        GatewayProviderConfig::ollama_native(ollama_base_url),
    );
    if let Ok(default_provider) = std::env::var("BM_LLM_GATEWAY_DEFAULT_PROVIDER") {
        config.default_provider = default_provider;
    }
    config.validate()?;

    let listener = TcpListener::bind(&config.server.bind_addr)?;
    let gateway = Arc::new(GatewayRuntime::open(config)?);
    let front = GatewayHttpFront::new(Arc::clone(&gateway), GatewayHttpFrontConfig::default())?;
    let front_config = front.config();
    let shared_client =
        ReqwestOpenAiCompatibleUpstream::build_shared_client(front_config.request_timeout)?;
    front.serve_listener_with_factory(listener, move || {
        Box::new(ReqwestGatewayConnectionHandler {
            gateway: Arc::clone(&gateway),
            client: shared_client.clone(),
        })
    })?;
    Ok(())
}

struct ReqwestGatewayConnectionHandler {
    gateway: Arc<GatewayRuntime>,
    client: reqwest::blocking::Client,
}

impl GatewayHttpConnectionHandler for ReqwestGatewayConnectionHandler {
    fn handle(
        &mut self,
        context: &bm_llm_gateway::GatewayRequestBudgetContext,
        stream: &mut bm_entry::EntryAcceptedTcpStream,
    ) -> bm_llm_gateway::Result<()> {
        let mut upstream = ReqwestOpenAiCompatibleUpstream::from_shared_client(self.client.clone());
        let mut ollama_upstream =
            ReqwestOllamaNativeUpstream::from_shared_client(self.client.clone());
        serve_llm_gateway_http_accepted_stream_in_request(
            &self.gateway,
            context,
            GatewayHttpRequestBindings::new(&mut upstream, &mut ollama_upstream),
            stream,
        )
    }
}

fn apply_shared_memory_runtime_env(config: &mut GatewayConfig) -> bm_llm_gateway::Result<()> {
    let profile = config.entry.store.profile();
    let store = if env_truthy("BM_MEMORY_STORE_MEMORY") {
        StoreBackendConfig::in_memory(profile).map(|store| store.with_fsync(false))
    } else if let Some(path) = std::env::var_os("BM_MEMORY_STORE_SQLITE") {
        StoreBackendConfig::sqlite(
            memory_store_path_from_env("BM_MEMORY_STORE_SQLITE", path)?,
            profile,
        )
        .map(|store| store.with_fsync(true))
    } else {
        return Err(GatewayError::invalid_config(
            "memory store backend must be explicit: set BM_MEMORY_STORE_MEMORY=1 or an absolute BM_MEMORY_STORE_SQLITE",
        ));
    }
    .map_err(|error| GatewayError::invalid_config(error.to_string()))?;
    config.entry.store = store;
    if let Ok(owner) = std::env::var("BM_MEMORY_OWNER_ID") {
        config.scope.local_owner_id = Some(owner);
    }
    if let Ok(agent) = std::env::var("BM_MEMORY_AGENT_ID") {
        config.scope.default_agent_id = agent;
    }
    if let Ok(channel) = std::env::var("BM_MEMORY_CHANNEL") {
        config.scope.default_channel = channel;
    }
    if let Ok(chat_id) = std::env::var("BM_MEMORY_CHAT_ID") {
        config.scope.default_chat_id = Some(chat_id);
    }
    if matches!(
        std::env::var("BM_LLM_GATEWAY_SCOPE_PROFILE").as_deref(),
        Ok("ollama_app")
    ) {
        config.scope.ollama_app.enabled = true;
        if let Ok(identity) = std::env::var("BM_LLM_GATEWAY_OLLAMA_APP_ID") {
            config.scope.ollama_app.local_app_identity = identity;
        } else {
            config.scope.ollama_app.local_app_identity = "ollama-app".to_string();
        }
    }
    Ok(())
}

fn memory_store_path_from_env(
    name: &str,
    raw: std::ffi::OsString,
) -> bm_llm_gateway::Result<PathBuf> {
    let path = PathBuf::from(raw);
    if path.is_absolute() {
        Ok(path)
    } else {
        Err(GatewayError::invalid_config(format!(
            "{name} must be an absolute path"
        )))
    }
}

fn env_truthy(name: &str) -> bool {
    matches!(
        std::env::var(name).as_deref(),
        Ok("1") | Ok("true") | Ok("TRUE") | Ok("yes") | Ok("YES")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Mutex, MutexGuard, OnceLock};

    struct EnvRestore {
        key: &'static str,
        old: Option<std::ffi::OsString>,
    }

    impl EnvRestore {
        fn new(key: &'static str) -> Self {
            Self {
                key,
                old: std::env::var_os(key),
            }
        }
    }

    impl Drop for EnvRestore {
        fn drop(&mut self) {
            if let Some(value) = self.old.as_ref() {
                std::env::set_var(self.key, value);
            } else {
                std::env::remove_var(self.key);
            }
        }
    }

    fn clear_store_env() -> Vec<EnvRestore> {
        let guards = vec![
            EnvRestore::new("BM_MEMORY_STORE_FILE"),
            EnvRestore::new("BM_MEMORY_STORE_SQLITE"),
            EnvRestore::new("BM_MEMORY_STORE_MEMORY"),
        ];
        std::env::remove_var("BM_MEMORY_STORE_FILE");
        std::env::remove_var("BM_MEMORY_STORE_SQLITE");
        std::env::remove_var("BM_MEMORY_STORE_MEMORY");
        guards
    }

    fn store_env_lock() -> MutexGuard<'static, ()> {
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| Mutex::new(())).lock().unwrap()
    }

    #[test]
    fn llm_gateway_requires_explicit_memory_store() {
        let _lock = store_env_lock();
        let _guards = clear_store_env();
        let mut config = GatewayConfig::default_for_local_dev();
        let error = apply_shared_memory_runtime_env(&mut config)
            .expect_err("store backend must be explicit");
        assert!(error.to_string().contains("explicit"), "{error}");
    }

    #[test]
    fn gateway_does_not_select_a_legacy_file_directory() {
        let _lock = store_env_lock();
        let _guards = clear_store_env();
        std::env::set_var(
            "BM_MEMORY_STORE_FILE",
            std::env::temp_dir().join("old-store"),
        );
        let mut config = GatewayConfig::default_for_local_dev();
        let error = apply_shared_memory_runtime_env(&mut config)
            .expect_err("SQLite or memory must be selected explicitly");
        assert!(error.to_string().contains("explicit"), "{error}");
    }

    #[test]
    fn llm_gateway_rejects_relative_persistent_store_path() {
        let _lock = store_env_lock();
        let _guards = clear_store_env();
        std::env::set_var("BM_MEMORY_STORE_SQLITE", "target/gateway.sqlite3");
        let mut config = GatewayConfig::default_for_local_dev();
        let error = apply_shared_memory_runtime_env(&mut config)
            .expect_err("relative sqlite store path must fail");
        assert!(error.to_string().contains("absolute"), "{error}");
    }

    #[test]
    fn llm_gateway_accepts_explicit_volatile_memory_store() {
        let _lock = store_env_lock();
        let _guards = clear_store_env();
        std::env::set_var("BM_MEMORY_STORE_MEMORY", "1");
        let mut config = GatewayConfig::default_for_local_dev();
        apply_shared_memory_runtime_env(&mut config).expect("explicit memory store");
        assert_eq!(config.entry.store.backend(), StoreBackendKind::InMemory);
        assert_eq!(config.entry.store.data_path(), None);
    }

    #[test]
    fn llm_gateway_derives_allowed_origins_for_transparent_bind_port() {
        let _lock = store_env_lock();
        let _bind_guard = EnvRestore::new("BM_LLM_GATEWAY_BIND");
        std::env::set_var("BM_LLM_GATEWAY_BIND", "127.0.0.1:11434");
        let mut config = GatewayConfig::default_for_local_dev();
        apply_bind_addr_env(&mut config).expect("valid 11434 bind addr");
        assert_eq!(config.server.bind_addr, "127.0.0.1:11434");
        assert_eq!(
            config.server.allowed_origins,
            vec![
                "http://127.0.0.1:11434".to_string(),
                "http://localhost:11434".to_string(),
                "http://[::1]:11434".to_string(),
            ]
        );
        config
            .validate()
            .expect("config with 11434 origins must validate");
    }

    fn clear_bearer_env() -> Vec<EnvRestore> {
        let keys = [
            "BM_LLM_GATEWAY_BEARER_TOKEN",
            "BM_LLM_GATEWAY_BEARER_PRINCIPAL_ID",
            "BM_LLM_GATEWAY_BEARER_OWNER_ID",
            "BM_LLM_GATEWAY_BEARER_CAPABILITIES",
        ];
        let guards = keys.into_iter().map(EnvRestore::new).collect();
        for key in keys {
            std::env::remove_var(key);
        }
        guards
    }

    #[test]
    fn llm_gateway_bearer_env_supports_non_loopback_and_fails_closed_on_malformed_config() {
        let _lock = store_env_lock();
        let _bind_guard = EnvRestore::new("BM_LLM_GATEWAY_BIND");
        let _bearer_guards = clear_bearer_env();

        // All 4 absent keeps local default.
        let mut config = GatewayConfig::default_for_local_dev();
        apply_bearer_auth_env(&mut config).expect("absent bearer env keeps local default");
        assert!(!config.entry.auth.has_bearer_verifier());

        // All 4 valid enables 0.0.0.0 bind validation.
        std::env::set_var("BM_LLM_GATEWAY_BIND", "0.0.0.0:8787");
        std::env::set_var("BM_LLM_GATEWAY_BEARER_TOKEN", "prod-token-123");
        std::env::set_var("BM_LLM_GATEWAY_BEARER_PRINCIPAL_ID", "svc-gateway");
        std::env::set_var("BM_LLM_GATEWAY_BEARER_OWNER_ID", "owner-prod");
        std::env::set_var(
            "BM_LLM_GATEWAY_BEARER_CAPABILITIES",
            "llm_gateway_protocol,project,maintain",
        );
        let mut remote_config = GatewayConfig::default_for_local_dev();
        apply_bind_addr_env(&mut remote_config).expect("bind addr");
        apply_bearer_auth_env(&mut remote_config).expect("valid 4-var bearer auth");
        assert!(remote_config.entry.auth.has_bearer_verifier());
        remote_config
            .validate()
            .expect("0.0.0.0 bind with bearer verifier must validate");

        // Partial configuration (1..3 vars present) must fail closed.
        std::env::remove_var("BM_LLM_GATEWAY_BEARER_CAPABILITIES");
        let mut partial = GatewayConfig::default_for_local_dev();
        assert!(apply_bearer_auth_env(&mut partial).is_err());

        // Only 1 var present (e.g., principal without token) must fail closed.
        std::env::remove_var("BM_LLM_GATEWAY_BEARER_TOKEN");
        std::env::remove_var("BM_LLM_GATEWAY_BEARER_OWNER_ID");
        assert!(apply_bearer_auth_env(&mut partial).is_err());

        // Whitespace-only token must fail closed.
        std::env::set_var("BM_LLM_GATEWAY_BEARER_TOKEN", "   ");
        std::env::set_var("BM_LLM_GATEWAY_BEARER_OWNER_ID", "owner-prod");
        std::env::set_var("BM_LLM_GATEWAY_BEARER_CAPABILITIES", "llm_gateway_protocol");
        assert!(apply_bearer_auth_env(&mut partial).is_err());

        // Empty or unknown capability must fail closed.
        std::env::set_var("BM_LLM_GATEWAY_BEARER_TOKEN", "prod-token-123");
        std::env::set_var(
            "BM_LLM_GATEWAY_BEARER_CAPABILITIES",
            "llm_gateway_protocol,",
        );
        assert!(apply_bearer_auth_env(&mut partial).is_err());
        std::env::set_var(
            "BM_LLM_GATEWAY_BEARER_CAPABILITIES",
            "llm_gateway_protocol,not_a_capability",
        );
        assert!(apply_bearer_auth_env(&mut partial).is_err());
    }
}
