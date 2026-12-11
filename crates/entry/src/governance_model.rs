use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use bm_sdk::{Error, Result, StoreBackendConfig, StoreBackendKind};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::endpoint_url::ParsedEndpointUrl;

const GOVERNANCE_MODEL_SCHEMA_VERSION: u32 = 3;
const DEFAULT_RESPONSE_MAX_BYTES: usize = 256 * 1024;
const MAX_INPUT_TOKENS: usize = 1_000_000;
const MAX_OUTPUT_TOKENS: usize = 131_072;
const REVISION_PREFIX: &str = "revision-";
const REVISION_SUFFIX: &str = ".json";
const LOCK_FILE: &str = ".binding.lock";
const PENDING_FILE: &str = ".revision.pending";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryGovernanceModelProtocol {
    OpenAiCompatible,
    OpenAiResponses,
    OllamaNative,
    AnthropicMessages,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum EntryGovernanceModelAuthMode {
    CredentialEnv {
        #[serde(rename = "credentialEnv")]
        credential_env: String,
    },
    LocalUnauthenticated,
}

impl EntryGovernanceModelAuthMode {
    pub fn credential_env(&self) -> Option<&str> {
        match self {
            Self::CredentialEnv { credential_env } => Some(credential_env),
            Self::LocalUnauthenticated => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EntryGovernanceModelConfigUpdate {
    pub enabled: bool,
    pub protocol: EntryGovernanceModelProtocol,
    pub endpoint: String,
    pub model: String,
    pub auth_mode: EntryGovernanceModelAuthMode,
    pub request_timeout_ms: u64,
    pub max_input_tokens: usize,
    pub max_output_tokens: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryGovernanceModelConfigView {
    pub configured: bool,
    pub readiness: String,
    pub persistence: String,
    pub binding_id: Option<String>,
    pub enabled: bool,
    pub protocol: Option<EntryGovernanceModelProtocol>,
    pub endpoint: Option<String>,
    pub model: Option<String>,
    pub auth_mode: Option<EntryGovernanceModelAuthMode>,
    pub credential_env: Option<String>,
    pub credential_configured: bool,
    pub request_timeout_ms: Option<u64>,
    pub max_input_tokens: Option<usize>,
    pub max_output_tokens: Option<usize>,
    pub config_revision: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EntryGovernanceModelProbePlan {
    pub protocol: EntryGovernanceModelProtocol,
    pub url: String,
    pub model: String,
    pub auth_mode: EntryGovernanceModelAuthMode,
    pub request_timeout_ms: u64,
    pub response_max_bytes: usize,
    pub body: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EntryGovernanceModelExecutionBinding {
    pub binding_id: String,
    pub protocol: EntryGovernanceModelProtocol,
    pub endpoint: String,
    pub model: String,
    pub auth_mode: EntryGovernanceModelAuthMode,
    pub request_timeout_ms: u64,
    pub max_input_tokens: usize,
    pub max_output_tokens: usize,
    pub config_revision: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StoredGovernanceModelBinding {
    schema_version: u32,
    binding_id: String,
    enabled: bool,
    protocol: EntryGovernanceModelProtocol,
    endpoint: String,
    model: String,
    auth_mode: EntryGovernanceModelAuthMode,
    request_timeout_ms: u64,
    max_input_tokens: usize,
    max_output_tokens: usize,
    config_revision: u64,
}

struct PersistentBindingPaths {
    legacy_path: PathBuf,
    binding_dir: PathBuf,
}

pub(crate) struct GovernanceUpdateLockGuard<'a> {
    _file_lock: Option<File>,
    _memory_guard: std::sync::MutexGuard<'a, ()>,
}

type BindingFileFingerprint = (u64, u64, Option<std::time::SystemTime>);

#[derive(Clone, Debug, Default)]
struct CachedGovernanceModelState {
    binding: Option<StoredGovernanceModelBinding>,
    file_fingerprint: Option<BindingFileFingerprint>,
    epoch: u64,
}

pub(crate) struct EntryGovernanceModelStore {
    paths: Option<PersistentBindingPaths>,
    binding_id: String,
    source_owner_id: String,
    source_config_id: String,
    state: Mutex<CachedGovernanceModelState>,
    ephemeral_revisions: Mutex<BTreeMap<u64, StoredGovernanceModelBinding>>,
    update_gate: Mutex<()>,
}

impl EntryGovernanceModelStore {
    pub(crate) fn open(
        store: &StoreBackendConfig,
        source_owner_id: &str,
        source_config_id: &str,
        profile: &str,
    ) -> Result<Self> {
        let binding_id = binding_id(source_owner_id, source_config_id, profile);
        let paths = governance_model_paths(store, &binding_id);
        if paths
            .as_ref()
            .is_some_and(|paths| paths.legacy_path.exists())
        {
            return Err(Error::config(
                "entry_governance_model",
                "legacy_reset_required",
            ));
        }
        let (binding, file_fingerprint) = match paths.as_ref() {
            Some(paths) => match scan_latest_revision_path(&paths.binding_dir)? {
                Some((revision, path)) => {
                    let fp = revision_file_fingerprint(&path, revision)?;
                    let binding = read_validated_revision(&path, revision, &binding_id)?;
                    (Some(binding), Some(fp))
                }
                None => (None, None),
            },
            None => (None, None),
        };
        let ephemeral_revisions = binding
            .iter()
            .map(|binding| (binding.config_revision, binding.clone()))
            .collect();
        Ok(Self {
            paths,
            binding_id,
            source_owner_id: source_owner_id.to_string(),
            source_config_id: source_config_id.to_string(),
            state: Mutex::new(CachedGovernanceModelState {
                binding,
                file_fingerprint,
                epoch: 0,
            }),
            ephemeral_revisions: Mutex::new(ephemeral_revisions),
            update_gate: Mutex::new(()),
        })
    }

    pub(crate) fn lock_update_gate(&self) -> Result<GovernanceUpdateLockGuard<'_>> {
        let _memory_guard = self
            .update_gate
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let _file_lock = if let Some(paths) = self.paths.as_ref() {
            fs::create_dir_all(&paths.binding_dir).map_err(|error| {
                Error::config(
                    "entry_governance_model",
                    format!("failed to create binding directory: {error}"),
                )
            })?;
            let lock = open_binding_lock(&paths.binding_dir)?;
            lock.lock().map_err(|error| {
                Error::config(
                    "entry_governance_model",
                    format!("failed to lock governance model binding: {error}"),
                )
            })?;
            Some(lock)
        } else {
            None
        };
        Ok(GovernanceUpdateLockGuard {
            _file_lock,
            _memory_guard,
        })
    }

    pub(crate) fn view(&self) -> EntryGovernanceModelConfigView {
        let Ok(binding) = self.refresh_latest_binding() else {
            return self.unconfigured_view("blocked_config_read");
        };
        match binding.as_ref() {
            Some(binding) => self.view_from_binding(binding),
            None => self.unconfigured_view("not_configured"),
        }
    }

    pub(crate) fn update_and_provider_binding(
        &self,
        update: EntryGovernanceModelConfigUpdate,
        gate: &GovernanceUpdateLockGuard<'_>,
    ) -> Result<(
        EntryGovernanceModelConfigView,
        Option<crate::GovernanceProviderBinding>,
    )> {
        let binding = self.commit_update(update, gate)?;
        let view = self.view_from_binding(&binding);
        let provider_binding = if binding.enabled {
            Some(self.provider_binding_from_stored(&binding)?)
        } else {
            None
        };
        Ok((view, provider_binding))
    }

    fn commit_update(
        &self,
        update: EntryGovernanceModelConfigUpdate,
        _gate: &GovernanceUpdateLockGuard<'_>,
    ) -> Result<StoredGovernanceModelBinding> {
        let update = normalize_and_validate_update(update)?;
        let (binding, file_fingerprint) = if let Some(paths) = self.paths.as_ref() {
            let latest = read_latest_binding(&paths.binding_dir, &self.binding_id)?;
            let binding = build_binding(&self.binding_id, update, latest.as_ref())?;
            write_immutable_revision(&paths.binding_dir, &binding)?;
            let fp = revision_file_fingerprint(
                &revision_path(&paths.binding_dir, binding.config_revision),
                binding.config_revision,
            )?;
            (binding, Some(fp))
        } else {
            let binding = {
                let state = lock_recover(&self.state);
                build_binding(&self.binding_id, update, state.binding.as_ref())?
            };
            lock_recover(&self.ephemeral_revisions)
                .insert(binding.config_revision, binding.clone());
            (binding, None)
        };
        let mut state = lock_recover(&self.state);
        state.binding = Some(binding.clone());
        state.file_fingerprint = file_fingerprint;
        state.epoch = state.epoch.wrapping_add(1);
        Ok(binding)
    }

    fn unconfigured_view(&self, readiness: &str) -> EntryGovernanceModelConfigView {
        EntryGovernanceModelConfigView {
            configured: false,
            readiness: readiness.to_string(),
            persistence: self.persistence_label().to_string(),
            binding_id: None,
            enabled: false,
            protocol: None,
            endpoint: None,
            model: None,
            auth_mode: None,
            credential_env: None,
            credential_configured: false,
            request_timeout_ms: None,
            max_input_tokens: None,
            max_output_tokens: None,
            config_revision: None,
        }
    }

    fn view_from_binding(
        &self,
        binding: &StoredGovernanceModelBinding,
    ) -> EntryGovernanceModelConfigView {
        let credential_configured = binding
            .auth_mode
            .credential_env()
            .is_some_and(is_env_var_configured);
        let readiness = if !binding.enabled {
            "disabled"
        } else if binding.auth_mode.credential_env().is_some() && !credential_configured {
            "missing_credential_env"
        } else {
            "ready"
        };
        EntryGovernanceModelConfigView {
            configured: true,
            readiness: readiness.to_string(),
            persistence: self.persistence_label().to_string(),
            binding_id: Some(binding.binding_id.clone()),
            enabled: binding.enabled,
            protocol: Some(binding.protocol),
            endpoint: Some(binding.endpoint.clone()),
            model: Some(binding.model.clone()),
            auth_mode: Some(binding.auth_mode.clone()),
            credential_env: binding.auth_mode.credential_env().map(str::to_string),
            credential_configured,
            request_timeout_ms: Some(binding.request_timeout_ms),
            max_input_tokens: Some(binding.max_input_tokens),
            max_output_tokens: Some(binding.max_output_tokens),
            config_revision: Some(binding.config_revision),
        }
    }

    fn provider_binding_from_stored(
        &self,
        binding: &StoredGovernanceModelBinding,
    ) -> Result<crate::GovernanceProviderBinding> {
        let provider_binding = crate::GovernanceProviderBinding::from_entry_binding(
            execution_binding_from_stored(binding)?,
            self.source_owner_id.clone(),
            self.source_config_id.clone(),
        );
        provider_binding.validate()?;
        Ok(provider_binding)
    }

    pub(crate) fn probe_plan(&self) -> Result<EntryGovernanceModelProbePlan> {
        let binding = self.refresh_latest_binding()?;
        let binding = binding.as_ref().ok_or_else(|| {
            Error::config(
                "entry_governance_model",
                "memory governance model is not configured",
            )
        })?;
        if !binding.enabled {
            return Err(Error::config(
                "entry_governance_model",
                "memory governance model is disabled",
            ));
        }
        let (url, body) = match binding.protocol {
            EntryGovernanceModelProtocol::OpenAiCompatible => (
                format!(
                    "{}/chat/completions",
                    binding.endpoint.trim_end_matches('/')
                ),
                json!({
                    "model": binding.model,
                    "messages": [{"role": "user", "content": "Reply with OK."}],
                    "stream": false,
                    "max_tokens": 8
                }),
            ),
            EntryGovernanceModelProtocol::OpenAiResponses => (
                openai_responses_url(&binding.endpoint),
                json!({
                    "model": binding.model,
                    "input": [{"role": "user", "content": "Reply with OK."}],
                    "stream": false,
                    "store": false,
                    "max_output_tokens": 16
                }),
            ),
            EntryGovernanceModelProtocol::OllamaNative => (
                format!("{}/chat", binding.endpoint.trim_end_matches('/')),
                json!({
                    "model": binding.model,
                    "messages": [{"role": "user", "content": "Reply with OK."}],
                    "stream": false,
                    "think": false,
                    "options": {"num_predict": 8}
                }),
            ),
            EntryGovernanceModelProtocol::AnthropicMessages => (
                format!("{}/messages", binding.endpoint.trim_end_matches('/')),
                json!({
                    "model": binding.model,
                    "messages": [{"role": "user", "content": "Reply with OK."}],
                    "stream": false,
                    "max_tokens": 8
                }),
            ),
        };
        Ok(EntryGovernanceModelProbePlan {
            protocol: binding.protocol,
            url,
            model: binding.model.clone(),
            auth_mode: binding.auth_mode.clone(),
            request_timeout_ms: binding.request_timeout_ms,
            response_max_bytes: DEFAULT_RESPONSE_MAX_BYTES,
            body: serde_json::to_vec(&body)
                .map_err(|error| Error::config("entry_governance_model", error.to_string()))?,
        })
    }

    pub(crate) fn execution_binding(&self) -> Result<EntryGovernanceModelExecutionBinding> {
        let binding = self.refresh_latest_binding()?;
        let binding = binding.as_ref().ok_or_else(|| {
            Error::config(
                "entry_governance_model",
                "memory governance model is not configured",
            )
        })?;
        if !binding.enabled {
            return Err(Error::config(
                "entry_governance_model",
                "memory governance model is disabled",
            ));
        }
        execution_binding_from_stored(binding)
    }

    pub(crate) fn execution_binding_for_revision(
        &self,
        config_revision: u64,
    ) -> Result<EntryGovernanceModelExecutionBinding> {
        if config_revision == 0 {
            return Err(Error::invalid_input(
                "entry_governance_model",
                "config revision must be greater than zero",
            ));
        }
        let binding = if let Some(paths) = self.paths.as_ref() {
            let path = revision_path(&paths.binding_dir, config_revision);
            if !path.exists() {
                return Err(Error::not_found(
                    "entry_governance_model",
                    "governance model config revision not found",
                ));
            }
            let binding = read_binding(&path)?;
            validate_stored_binding(&binding, &self.binding_id)?;
            if binding.config_revision != config_revision {
                return Err(Error::config(
                    "entry_governance_model",
                    "governance model revision filename differs from payload",
                ));
            }
            binding
        } else {
            lock_recover(&self.ephemeral_revisions)
                .get(&config_revision)
                .cloned()
                .ok_or_else(|| {
                    Error::not_found(
                        "entry_governance_model",
                        "governance model config revision not found",
                    )
                })?
        };
        execution_binding_from_stored(&binding)
    }

    fn persistence_label(&self) -> &'static str {
        if self.paths.is_some() {
            "durable"
        } else {
            "ephemeral"
        }
    }

    fn refresh_latest_binding(&self) -> Result<Option<StoredGovernanceModelBinding>> {
        let Some(paths) = self.paths.as_ref() else {
            return Ok(lock_recover(&self.state).binding.clone());
        };
        let (start_epoch, cached_fp, cached_binding) = {
            let state = lock_recover(&self.state);
            (state.epoch, state.file_fingerprint, state.binding.clone())
        };
        // Revisions are strictly sequential (1, 2, ...). Probe O(1) exact revision
        // paths instead of scanning the historical revision directory on every call.
        let probed_latest = match cached_fp {
            Some((cached_rev, _, _)) => {
                let next_path = revision_path(&paths.binding_dir, cached_rev.saturating_add(1));
                if !next_path.exists() {
                    let cur_path = revision_path(&paths.binding_dir, cached_rev);
                    if cur_path.exists() {
                        let cur_fp = revision_file_fingerprint(&cur_path, cached_rev)?;
                        if cached_fp == Some(cur_fp) {
                            return Ok(cached_binding);
                        }
                        Some((cached_rev, cur_path))
                    } else {
                        scan_latest_revision_path(&paths.binding_dir)?
                    }
                } else {
                    let mut rev = cached_rev.saturating_add(1);
                    let mut path = next_path;
                    loop {
                        let candidate = revision_path(&paths.binding_dir, rev.saturating_add(1));
                        if !candidate.exists() {
                            break;
                        }
                        rev = rev.saturating_add(1);
                        path = candidate;
                    }
                    Some((rev, path))
                }
            }
            None => {
                let first_path = revision_path(&paths.binding_dir, 1);
                if !first_path.exists() {
                    if !paths.binding_dir.exists() {
                        return Ok(None);
                    }
                    scan_latest_revision_path(&paths.binding_dir)?
                } else {
                    let mut rev = 1u64;
                    let mut path = first_path;
                    loop {
                        let candidate = revision_path(&paths.binding_dir, rev.saturating_add(1));
                        if !candidate.exists() {
                            break;
                        }
                        rev = rev.saturating_add(1);
                        path = candidate;
                    }
                    Some((rev, path))
                }
            }
        };
        let (latest, next_fp) = match probed_latest {
            Some((disk_rev, path)) => {
                let disk_fp = revision_file_fingerprint(&path, disk_rev)?;
                if cached_fp == Some(disk_fp) {
                    return Ok(cached_binding);
                }
                let binding = read_validated_revision(&path, disk_rev, &self.binding_id)?;
                (Some(binding), Some(disk_fp))
            }
            None => (None, None),
        };
        let mut state = lock_recover(&self.state);
        if state.epoch != start_epoch {
            return Ok(state.binding.clone());
        }
        state.binding = latest.clone();
        state.file_fingerprint = next_fp;
        state.epoch = state.epoch.wrapping_add(1);
        Ok(latest)
    }
}

impl crate::GovernanceBindingSource for EntryGovernanceModelStore {
    fn current_binding(&self) -> Result<Option<crate::GovernanceProviderBinding>> {
        let Some(binding) = self.refresh_latest_binding()? else {
            return Ok(None);
        };
        if !binding.enabled {
            return Ok(None);
        }
        self.provider_binding_from_stored(&binding).map(Some)
    }

    fn with_current_binding(
        &self,
        operation: &mut dyn FnMut(Option<crate::GovernanceProviderBinding>) -> Result<()>,
    ) -> Result<()> {
        let _gate = self.lock_update_gate()?;
        operation(self.current_binding()?)
    }
}

fn governance_model_paths(
    store: &StoreBackendConfig,
    binding_id: &str,
) -> Option<PersistentBindingPaths> {
    if matches!(
        store.backend(),
        StoreBackendKind::InMemory | StoreBackendKind::Embedded
    ) {
        return None;
    }
    let data_path = store.data_path()?;
    let legacy_path = append_suffix(data_path, ".memory-governance-model.json");
    let root = append_suffix(data_path, ".memory-governance-model");
    let binding_name = binding_id
        .strip_prefix("governance-model:")
        .unwrap_or(binding_id);
    Some(PersistentBindingPaths {
        legacy_path,
        binding_dir: root.join(binding_name),
    })
}

fn append_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut value = path.as_os_str().to_os_string();
    value.push(suffix);
    PathBuf::from(value)
}

fn binding_id(source_owner_id: &str, source_config_id: &str, profile: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"bm.entry.memory-governance-model-binding.v2\0");
    for value in [source_owner_id, source_config_id, profile] {
        hasher.update((value.len() as u64).to_be_bytes());
        hasher.update(value.as_bytes());
    }
    let digest = hasher.finalize();
    let short = digest[..12]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    format!("governance-model:{short}")
}

fn normalize_and_validate_update(
    mut update: EntryGovernanceModelConfigUpdate,
) -> Result<EntryGovernanceModelConfigUpdate> {
    let endpoint = validate_endpoint(&update.endpoint)?;
    endpoint.exact_origin_with_stage("entry_governance_model")?;
    update.endpoint = endpoint.as_str().trim_end_matches('/').to_string();
    update.model = update.model.trim().to_string();
    if update.model.is_empty() {
        return Err(Error::invalid_input(
            "entry_governance_model",
            "model must not be empty",
        ));
    }
    if update.model.len() > 256 {
        return Err(Error::invalid_input(
            "entry_governance_model",
            "model exceeds 256 characters",
        ));
    }
    match &mut update.auth_mode {
        EntryGovernanceModelAuthMode::CredentialEnv { credential_env } => {
            *credential_env = credential_env.trim().to_string();
            if !is_valid_env_name(credential_env) {
                return Err(Error::invalid_input(
                    "entry_governance_model",
                    "credential_env must be an environment variable name",
                ));
            }
        }
        EntryGovernanceModelAuthMode::LocalUnauthenticated => {
            if !endpoint.is_loopback() {
                return Err(Error::invalid_input(
                    "entry_governance_model",
                    "remote_endpoint_requires_credential_env",
                ));
            }
        }
    }
    if !(1_000..=600_000).contains(&update.request_timeout_ms) {
        return Err(Error::invalid_input(
            "entry_governance_model",
            "request_timeout_ms must be between 1000 and 600000",
        ));
    }
    if !(1..=MAX_INPUT_TOKENS).contains(&update.max_input_tokens)
        || !(1..=MAX_OUTPUT_TOKENS).contains(&update.max_output_tokens)
    {
        return Err(Error::invalid_input(
            "entry_governance_model",
            "token budgets exceed governance model limits",
        ));
    }
    Ok(update)
}

fn build_binding(
    binding_id: &str,
    update: EntryGovernanceModelConfigUpdate,
    previous: Option<&StoredGovernanceModelBinding>,
) -> Result<StoredGovernanceModelBinding> {
    let config_revision = previous.map_or(Ok(1), |current| {
        current.config_revision.checked_add(1).ok_or_else(|| {
            Error::config(
                "entry_governance_model",
                "governance model config revision overflow",
            )
        })
    })?;
    Ok(StoredGovernanceModelBinding {
        schema_version: GOVERNANCE_MODEL_SCHEMA_VERSION,
        binding_id: binding_id.to_string(),
        enabled: update.enabled,
        protocol: update.protocol,
        endpoint: update.endpoint,
        model: update.model,
        auth_mode: update.auth_mode,
        request_timeout_ms: update.request_timeout_ms,
        max_input_tokens: update.max_input_tokens,
        max_output_tokens: update.max_output_tokens,
        config_revision,
    })
}

fn execution_binding_from_stored(
    binding: &StoredGovernanceModelBinding,
) -> Result<EntryGovernanceModelExecutionBinding> {
    if !binding.enabled {
        return Err(Error::config(
            "entry_governance_model",
            "memory governance model is disabled",
        ));
    }
    Ok(EntryGovernanceModelExecutionBinding {
        binding_id: binding.binding_id.clone(),
        protocol: binding.protocol,
        endpoint: binding.endpoint.clone(),
        model: binding.model.clone(),
        auth_mode: binding.auth_mode.clone(),
        request_timeout_ms: binding.request_timeout_ms,
        max_input_tokens: binding.max_input_tokens,
        max_output_tokens: binding.max_output_tokens,
        config_revision: binding.config_revision,
    })
}

fn validate_stored_binding(
    binding: &StoredGovernanceModelBinding,
    expected_binding_id: &str,
) -> Result<()> {
    if binding.schema_version != GOVERNANCE_MODEL_SCHEMA_VERSION {
        return Err(Error::config(
            "entry_governance_model",
            "unsupported memory governance model schema version",
        ));
    }
    if binding.binding_id != expected_binding_id {
        return Err(Error::config(
            "entry_governance_model",
            "memory governance model binding identity mismatch",
        ));
    }
    let update = EntryGovernanceModelConfigUpdate {
        enabled: binding.enabled,
        protocol: binding.protocol,
        endpoint: binding.endpoint.clone(),
        model: binding.model.clone(),
        auth_mode: binding.auth_mode.clone(),
        request_timeout_ms: binding.request_timeout_ms,
        max_input_tokens: binding.max_input_tokens,
        max_output_tokens: binding.max_output_tokens,
    };
    normalize_and_validate_update(update).map(|_| ())
}

fn validate_endpoint(endpoint: &str) -> Result<ParsedEndpointUrl> {
    ParsedEndpointUrl::parse_with_stage(endpoint.trim(), "entry_governance_model")
}

pub(crate) fn openai_responses_url(endpoint: &str) -> String {
    let trimmed = endpoint.trim_end_matches('/');
    if ParsedEndpointUrl::parse(trimmed)
        .ok()
        .is_some_and(|parsed| parsed.path().trim_end_matches('/').ends_with("/responses"))
    {
        trimmed.to_string()
    } else {
        format!("{trimmed}/responses")
    }
}

fn lock_recover<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn is_env_var_configured(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|value| !value.to_string_lossy().trim().is_empty())
}

fn is_valid_env_name(value: &str) -> bool {
    let mut chars = value.chars();
    matches!(chars.next(), Some('_' | 'A'..='Z' | 'a'..='z'))
        && chars.all(|ch| matches!(ch, '_' | 'A'..='Z' | 'a'..='z' | '0'..='9'))
}

fn open_binding_lock(binding_dir: &Path) -> Result<File> {
    OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(binding_dir.join(LOCK_FILE))
        .map_err(|error| {
            Error::config(
                "entry_governance_model",
                format!("failed to open governance model binding lock: {error}"),
            )
        })
}

fn scan_latest_revision_path(binding_dir: &Path) -> Result<Option<(u64, PathBuf)>> {
    if !binding_dir.exists() {
        return Ok(None);
    }
    let mut latest: Option<(u64, PathBuf)> = None;
    for entry in fs::read_dir(binding_dir).map_err(|error| {
        Error::config(
            "entry_governance_model",
            format!("failed to list governance model revisions: {error}"),
        )
    })? {
        let entry = entry.map_err(|error| {
            Error::config(
                "entry_governance_model",
                format!("failed to inspect governance model revision: {error}"),
            )
        })?;
        let name = entry.file_name();
        let name = name.to_str().ok_or_else(|| {
            Error::config(
                "entry_governance_model",
                "governance model revision filename is not UTF-8",
            )
        })?;
        if let Some(revision) = parse_revision_name(name) {
            if latest
                .as_ref()
                .is_none_or(|(best_rev, _)| revision > *best_rev)
            {
                latest = Some((revision, entry.path()));
            }
        } else if !matches!(name, LOCK_FILE | PENDING_FILE) {
            return Err(Error::config(
                "entry_governance_model",
                "unexpected file in governance model binding directory",
            ));
        }
    }
    Ok(latest)
}

fn revision_file_fingerprint(path: &Path, revision: u64) -> Result<BindingFileFingerprint> {
    let meta = fs::metadata(path).map_err(|error| {
        Error::config(
            "entry_governance_model",
            format!("failed to stat governance model revision: {error}"),
        )
    })?;
    Ok((revision, meta.len(), meta.modified().ok()))
}

fn read_validated_revision(
    path: &Path,
    revision: u64,
    expected_binding_id: &str,
) -> Result<StoredGovernanceModelBinding> {
    let binding = read_binding(path)?;
    validate_stored_binding(&binding, expected_binding_id)?;
    if binding.config_revision != revision {
        return Err(Error::config(
            "entry_governance_model",
            "governance model revision filename differs from payload",
        ));
    }
    Ok(binding)
}

fn read_latest_binding(
    binding_dir: &Path,
    expected_binding_id: &str,
) -> Result<Option<StoredGovernanceModelBinding>> {
    let Some((revision, path)) = scan_latest_revision_path(binding_dir)? else {
        return Ok(None);
    };
    read_validated_revision(&path, revision, expected_binding_id).map(Some)
}

fn parse_revision_name(name: &str) -> Option<u64> {
    let digits = name
        .strip_prefix(REVISION_PREFIX)?
        .strip_suffix(REVISION_SUFFIX)?;
    (digits.len() == 20 && digits.bytes().all(|byte| byte.is_ascii_digit()))
        .then(|| digits.parse().ok())
        .flatten()
}

fn revision_path(binding_dir: &Path, revision: u64) -> PathBuf {
    binding_dir.join(format!("{REVISION_PREFIX}{revision:020}{REVISION_SUFFIX}"))
}

fn read_binding(path: &Path) -> Result<StoredGovernanceModelBinding> {
    let bytes = fs::read(path).map_err(|error| {
        Error::config(
            "entry_governance_model",
            format!("failed to read governance model config: {error}"),
        )
    })?;
    serde_json::from_slice(&bytes).map_err(|error| {
        Error::config(
            "entry_governance_model",
            format!("invalid governance model config: {error}"),
        )
    })
}

fn write_immutable_revision(
    binding_dir: &Path,
    binding: &StoredGovernanceModelBinding,
) -> Result<()> {
    let final_path = revision_path(binding_dir, binding.config_revision);
    if final_path.exists() {
        return Err(Error::conflict(
            "entry_governance_model",
            "governance model revision already exists",
        ));
    }
    let pending_path = binding_dir.join(PENDING_FILE);
    if pending_path.exists() {
        fs::remove_file(&pending_path).map_err(|error| {
            Error::config(
                "entry_governance_model",
                format!("failed to remove stale pending revision: {error}"),
            )
        })?;
    }
    let bytes = serde_json::to_vec_pretty(binding)
        .map_err(|error| Error::config("entry_governance_model", error.to_string()))?;
    let mut pending = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&pending_path)
        .map_err(|error| {
            Error::config(
                "entry_governance_model",
                format!("failed to create pending governance model revision: {error}"),
            )
        })?;
    pending.write_all(&bytes).map_err(|error| {
        Error::config(
            "entry_governance_model",
            format!("failed to write pending governance model revision: {error}"),
        )
    })?;
    pending.sync_all().map_err(|error| {
        Error::config(
            "entry_governance_model",
            format!("failed to sync pending governance model revision: {error}"),
        )
    })?;
    drop(pending);
    fs::rename(&pending_path, &final_path).map_err(|error| {
        Error::config(
            "entry_governance_model",
            format!("failed to publish governance model revision: {error}"),
        )
    })?;
    #[cfg(unix)]
    File::open(binding_dir)
        .and_then(|directory| directory.sync_all())
        .map_err(|error| {
            Error::config(
                "entry_governance_model",
                format!("failed to sync governance model binding directory: {error}"),
            )
        })?;
    Ok(())
}
