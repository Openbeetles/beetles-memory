use super::*;

const PROVIDER_AUTHORIZATION_STAGE: &str = "governance_provider_authorization";

pub(super) struct ProviderExecutionAuthority<'a> {
    source: &'a dyn GovernanceBindingSource,
    owner_id: &'a str,
    config_id: &'a str,
    revision: u64,
    stop: &'a AtomicBool,
    attachment_active: &'a AtomicBool,
}

impl ProviderExecutionAuthority<'_> {
    fn validate_binding(&self, binding: Option<GovernanceProviderBinding>) -> bm_sdk::Result<()> {
        ensure_learning_execution_active(self.stop, self.attachment_active)?;
        if !binding.is_some_and(|binding| {
            binding.source_owner_id == self.owner_id
                && binding.source_config_id == self.config_id
                && binding.source_revision == self.revision
        }) {
            return Err(bm_sdk::Error::conflict(
                PROVIDER_AUTHORIZATION_STAGE,
                "provider configuration changed or was disabled",
            ));
        }
        Ok(())
    }

    fn revalidate(&self) -> bm_sdk::Result<()> {
        self.validate_binding(self.source.current_binding()?)
    }
}

impl bm_sdk::GovernanceCommitAuthority for ProviderExecutionAuthority<'_> {
    fn commit(&self, operation: &mut dyn FnMut() -> bm_sdk::Result<()>) -> bm_sdk::Result<()> {
        self.source.with_current_binding(&mut |binding| {
            self.validate_binding(binding)?;
            operation()
        })
    }
}

fn port_failure(error: bm_sdk::Error) -> GovernanceExecutionPortFailure {
    if error.stage() == PROVIDER_AUTHORIZATION_STAGE {
        GovernanceExecutionPortFailure::ProviderAuthorizationRevoked
    } else {
        GovernanceExecutionPortFailure::Other(error)
    }
}

pub(super) struct OfficialLearningExecutionPort {
    pub(super) binding_source: Arc<dyn GovernanceBindingSource>,
    pub(super) credential_resolver: Arc<dyn GovernanceCredentialResolver>,
    pub(super) http_client_factory: Option<Arc<dyn crate::GovernanceLlmHttpClientFactory>>,
    pub(super) stop: Arc<AtomicBool>,
    pub(super) attachment_active: Arc<AtomicBool>,
    pub(super) active_lease: Arc<Mutex<Option<bm_sdk::GovernanceLeaseHandle>>>,
}

struct ActiveLeaseGuard<'a> {
    slot: &'a Mutex<Option<bm_sdk::GovernanceLeaseHandle>>,
}

impl Drop for ActiveLeaseGuard<'_> {
    fn drop(&mut self) {
        *lock_recover(self.slot) = None;
    }
}

impl GovernanceExecutionPort for OfficialLearningExecutionPort {
    fn execution_available(&self) -> bool {
        self.http_client_factory.is_some()
    }

    fn execute(
        &mut self,
        _envelope: &AuthorizedGovernanceEnvelope,
        binding: &ImmutableGovernanceExecutionBinding,
        egress: &GovernanceEgressAuthority,
        operation: &mut dyn GovernanceExecutionOperation,
    ) -> std::result::Result<(), GovernanceExecutionPortFailure> {
        *lock_recover(&self.active_lease) = Some(egress.lease_handle());
        let _active_lease_guard = ActiveLeaseGuard {
            slot: &self.active_lease,
        };
        let Some(http_client_factory) = &self.http_client_factory else {
            let _ = (binding, egress, operation);
            return Err(GovernanceExecutionPortFailure::CapabilityUnavailable);
        };
        let authority = ProviderExecutionAuthority {
            source: self.binding_source.as_ref(),
            owner_id: &binding.source_owner_id,
            config_id: &binding.source_config_id,
            revision: binding.binding_revision,
            stop: &self.stop,
            attachment_active: &self.attachment_active,
        };
        authority.revalidate().map_err(port_failure)?;
        egress
            .revalidate_before_egress()
            .map_err(GovernanceExecutionPortFailure::Other)?;
        let credential = binding
            .credential_reference
            .as_ref()
            .map(|reference| {
                let safe_id = credential_reference_safe_id(reference);
                let request = GovernanceCredentialRequest {
                    binding_id: binding.binding_id.clone(),
                    binding_revision: binding.binding_revision,
                    credential_reference: reference.clone(),
                    credential_reference_safe_id: safe_id.clone(),
                    purpose: "post_turn_long_term_learning",
                };
                match self.credential_resolver.resolve(&request) {
                    Ok(resolved) => {
                        if resolved.reference_safe_id != safe_id {
                            return Err(GovernanceExecutionPortFailure::Other(
                                bm_sdk::Error::conflict(
                                    "governance_credential",
                                    "resolver returned a different credential reference",
                                ),
                            ));
                        }
                        Ok(resolved)
                    }
                    Err(error) if error.stage() == "governance_credential_missing" => {
                        Err(GovernanceExecutionPortFailure::CredentialMissing {
                            credential_ref_safe_id: safe_id,
                        })
                    }
                    Err(error) if error.stage() == "governance_credential_locked" => {
                        Err(GovernanceExecutionPortFailure::CredentialLocked {
                            credential_ref_safe_id: safe_id,
                        })
                    }
                    Err(error) => Err(GovernanceExecutionPortFailure::Other(error)),
                }
            })
            .transpose()?;
        egress
            .revalidate_before_egress()
            .map_err(GovernanceExecutionPortFailure::Other)?;
        let credential_authority = credential
            .as_ref()
            .map(|credential| (credential.reference_safe_id.clone(), credential.generation));
        let parsed_endpoint = crate::endpoint_url::ParsedEndpointUrl::parse(&binding.endpoint)
            .map_err(GovernanceExecutionPortFailure::Other)?;
        let expected_origin = crate::governance_model_client::exact_origin(&parsed_endpoint)
            .map_err(GovernanceExecutionPortFailure::Other)?;
        let mut http = http_client_factory
            .build_for_endpoint(
                &binding.endpoint,
                binding.request_timeout_ms,
                DEFAULT_RESPONSE_MAX_BYTES,
            )
            .map_err(GovernanceExecutionPortFailure::Other)?;
        let llm = ConfiguredGovernanceLlmClient::new(
            GovernanceProviderBinding::llm_binding(binding)
                .map_err(GovernanceExecutionPortFailure::Other)?,
        );
        let mut authorized_http = CredentialInjectingHttpClient {
            provider_authority: Some(&authority),
            inner: http.as_mut(),
            expected_origin,
            protocol: binding.protocol,
            credential,
            response_max_bytes: DEFAULT_RESPONSE_MAX_BYTES,
            stop: Arc::clone(&self.stop),
            attachment_active: Arc::clone(&self.attachment_active),
        };
        match operation.run_with_commit_authority(&mut authorized_http, &llm, Some(&authority)) {
            Err(bm_sdk::Error::Http {
                status_code: 401, ..
            }) => {
                let (credential_ref_safe_id, credential_generation) = credential_authority
                    .ok_or_else(|| {
                        GovernanceExecutionPortFailure::Other(bm_sdk::Error::config(
                            "governance_credential",
                            "remote authentication rejection lacks credential authority",
                        ))
                    })?;
                Err(GovernanceExecutionPortFailure::CredentialRejected {
                    credential_ref_safe_id,
                    credential_generation,
                })
            }
            Err(bm_sdk::Error::Http {
                status_code: 403, ..
            }) => Err(GovernanceExecutionPortFailure::ProviderPermissionDenied {
                provider_permission_generation: binding.provider_permission_generation,
            }),
            Err(error) => Err(port_failure(error)),
            Ok(()) => Ok(()),
        }
    }
}

pub(super) fn credential_reference_safe_id(reference: &str) -> String {
    format!(
        "sha256:{:x}",
        Sha256::digest(format!("governance_credential_ref_v1\0{reference}"))
    )
}

pub(super) struct CredentialInjectingHttpClient<'a> {
    pub(super) provider_authority: Option<&'a ProviderExecutionAuthority<'a>>,
    pub(super) inner: &'a mut dyn bm_sdk::LlmHttpClient,
    pub(super) expected_origin: (String, String, u16),
    pub(super) protocol: PostTurnGovernanceProviderProtocolV1,
    pub(super) credential: Option<ResolvedGovernanceCredential>,
    pub(super) response_max_bytes: usize,
    pub(super) stop: Arc<AtomicBool>,
    pub(super) attachment_active: Arc<AtomicBool>,
}

impl CredentialInjectingHttpClient<'_> {
    fn with_authorized_headers<T>(
        &mut self,
        url: &str,
        headers: &[(&str, &str)],
        call: impl FnOnce(&mut dyn bm_sdk::LlmHttpClient, &str, &[(&str, &str)]) -> bm_sdk::Result<T>,
    ) -> bm_sdk::Result<T> {
        let target = crate::endpoint_url::ParsedEndpointUrl::parse(url)?;
        let target_origin = crate::governance_model_client::exact_origin(&target)?;
        if target_origin != self.expected_origin {
            return Err(bm_sdk::Error::conflict(
                "governance_model_http",
                "governance request origin differs from the immutable binding",
            ));
        }
        let auth_header = self
            .credential
            .as_ref()
            .map(|credential| credential.auth_header(self.protocol))
            .transpose()?;
        let mut exact_headers = headers.to_vec();
        if let Some(auth_header) = auth_header.as_ref() {
            exact_headers.push(auth_header.as_header());
        }
        self.revalidate()?;
        let result = call(self.inner, target.as_str(), &exact_headers);
        self.revalidate()?;
        result
    }

    fn revalidate(&self) -> bm_sdk::Result<()> {
        if let Some(authority) = self.provider_authority {
            authority.revalidate()
        } else {
            ensure_learning_execution_active(&self.stop, &self.attachment_active)
        }
    }
}

impl bm_sdk::LlmHttpClient for CredentialInjectingHttpClient<'_> {
    fn do_post(
        &mut self,
        url: &str,
        headers: &[(&str, &str)],
        body: &[u8],
    ) -> bm_sdk::Result<(u16, bm_sdk::ResponseBody)> {
        let (status, response) =
            self.with_authorized_headers(url, headers, |inner, target_url, exact_headers| {
                inner.do_post(target_url, exact_headers, body)
            })?;
        if response.as_ref().len() > self.response_max_bytes {
            return Err(bm_sdk::Error::config(
                "governance_model_http_budget",
                format!(
                    "governance model response exceeded {} byte budget",
                    self.response_max_bytes
                ),
            ));
        }
        Ok((status, response))
    }

    fn do_post_streaming(
        &mut self,
        url: &str,
        headers: &[(&str, &str)],
        body: &[u8],
        max_response_bytes: Option<usize>,
        on_chunk: &mut dyn FnMut(&[u8]) -> bm_sdk::Result<()>,
    ) -> bm_sdk::Result<u16> {
        self.with_authorized_headers(url, headers, |inner, target_url, exact_headers| {
            inner.do_post_streaming(
                target_url,
                exact_headers,
                body,
                max_response_bytes,
                on_chunk,
            )
        })
    }
}

fn ensure_learning_execution_active(
    stop: &AtomicBool,
    attachment_active: &AtomicBool,
) -> bm_sdk::Result<()> {
    if stop.load(Ordering::Acquire) || !attachment_active.load(Ordering::Acquire) {
        return Err(bm_sdk::Error::Other {
            source: Box::new(std::io::Error::new(
                std::io::ErrorKind::Interrupted,
                "memory learning execution authority is no longer active",
            )),
            stage: "memory_learning_execution_fence",
        });
    }
    Ok(())
}

struct IdleGovernanceHttpClient<'a> {
    inner: &'a ServiceInner,
    attachment: &'a AttachedRuntime,
    factory: &'a dyn crate::GovernanceLlmHttpClientFactory,
    binding: &'a GovernanceProviderBinding,
    canonical_binding_id: String,
    authority: &'a ProviderExecutionAuthority<'a>,
    expected_origin: (String, String, u16),
    prepared: Option<(
        Box<dyn bm_sdk::LlmHttpClient>,
        Option<ResolvedGovernanceCredential>,
    )>,
}

impl bm_sdk::LlmHttpClient for IdleGovernanceHttpClient<'_> {
    fn do_post(
        &mut self,
        url: &str,
        headers: &[(&str, &str)],
        body: &[u8],
    ) -> bm_sdk::Result<(u16, bm_sdk::ResponseBody)> {
        if self.prepared.is_none() {
            self.authority.revalidate()?;
            let credential = self
                .binding
                .credential_reference
                .as_ref()
                .map(|reference| {
                    let safe_id = credential_reference_safe_id(reference);
                    let request = GovernanceCredentialRequest {
                        binding_id: self.canonical_binding_id.clone(),
                        binding_revision: self.binding.source_revision,
                        credential_reference: reference.clone(),
                        credential_reference_safe_id: safe_id.clone(),
                        purpose: "idle_self_runtime_tick",
                    };
                    let credential = self.inner.credential_resolver.resolve(&request)?;
                    if credential.reference_safe_id != safe_id {
                        return Err(bm_sdk::Error::conflict(
                            "governance_credential",
                            "resolver returned a different credential reference",
                        ));
                    }
                    Ok(credential)
                })
                .transpose()?;
            let http = self.factory.build_for_endpoint(
                &self.binding.endpoint,
                self.binding.request_timeout_ms,
                DEFAULT_RESPONSE_MAX_BYTES,
            )?;
            self.prepared = Some((http, credential));
        }
        let (http, credential) = self
            .prepared
            .as_mut()
            .expect("initialized idle HTTP client");
        let mut client = CredentialInjectingHttpClient {
            provider_authority: Some(self.authority),
            inner: http.as_mut(),
            expected_origin: self.expected_origin.clone(),
            protocol: self.binding.install_request().protocol,
            credential: credential.take(),
            response_max_bytes: DEFAULT_RESPONSE_MAX_BYTES,
            stop: Arc::clone(&self.inner.stop),
            attachment_active: Arc::clone(&self.attachment.active),
        };
        let response = client.do_post(url, headers, body);
        *credential = client.credential;
        response
    }
}

pub(super) fn run_idle_autonomy_tick_if_due(
    inner: &ServiceInner,
    attachment: &AttachedRuntime,
) -> bm_sdk::Result<Option<(Option<MemoryLearningWake>, String)>> {
    let (Some(factory), Some(binding)) = (
        inner.http_client_factory.as_deref(),
        inner.binding_source.current_binding()?,
    ) else {
        return Ok(None);
    };
    let authority = ProviderExecutionAuthority {
        source: inner.binding_source.as_ref(),
        owner_id: &binding.source_owner_id,
        config_id: &binding.source_config_id,
        revision: binding.source_revision,
        stop: &inner.stop,
        attachment_active: &attachment.active,
    };
    binding.validate()?;
    let canonical_binding_id = binding.canonical_binding_id()?;
    let parsed_endpoint = crate::endpoint_url::ParsedEndpointUrl::parse(&binding.endpoint)?;
    let mut http = IdleGovernanceHttpClient {
        inner,
        attachment,
        factory,
        binding: &binding,
        canonical_binding_id: canonical_binding_id.clone(),
        authority: &authority,
        expected_origin: crate::governance_model_client::exact_origin(&parsed_endpoint)?,
        prepared: None,
    };
    let llm = ConfiguredGovernanceLlmClient::new(EntryGovernanceModelExecutionBinding {
        binding_id: canonical_binding_id,
        protocol: binding.protocol,
        endpoint: binding.endpoint.clone(),
        model: binding.model_id.clone(),
        auth_mode: EntryGovernanceModelAuthMode::LocalUnauthenticated,
        request_timeout_ms: binding.request_timeout_ms,
        max_input_tokens: binding.max_input_tokens,
        max_output_tokens: binding.max_output_tokens,
        config_revision: binding.source_revision,
    });
    let runtime = attachment.engine.runtime();
    let report = runtime.run_idle_self_runtime_tick_with_authority(
        &mut http,
        &llm,
        bm_sdk::MemoryIdleSelfRuntimeRequest::default(),
        Some(&authority),
    )?;
    let next_wake = report.next_eligible_idle_at.map(|next_at| {
        let delay = next_at.saturating_sub(runtime.config().clock.now_secs());
        MemoryLearningWake::After(Duration::from_secs(delay.max(1)))
    });
    Ok(Some((next_wake, report.reason)))
}
