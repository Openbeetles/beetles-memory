//! Process-level entry runtime for Beetle Memory.

#[cfg(all(
    feature = "governance-model-client-reqwest",
    any(
        feature = "profile-esp-standalone-memory",
        feature = "profile-esp-embedded-sdk",
        target_os = "espidf"
    )
))]
compile_error!(
    "bm-entry governance-model-client-reqwest is forbidden for ESP profiles; disable reqwest/std governance client features or use bm-sdk directly."
);

#[cfg(all(
    any(feature = "tls-ring", feature = "tls-aws-lc"),
    any(
        feature = "profile-esp-standalone-memory",
        feature = "profile-esp-embedded-sdk",
        target_os = "espidf"
    )
))]
compile_error!(
    "bm-entry tls-ring and tls-aws-lc are forbidden for ESP profiles; disable desktop/server TLS features or use bm-sdk directly."
);

mod accepted_tcp;
mod auth;
mod config;
mod console;
mod console_gateway_probe;
mod endpoint_url;
mod error;
mod governance_model;
mod governance_model_client;
mod http_ingress;
mod http_wire;
mod idempotency;
mod learning_service;
mod network_front;
mod response;
mod runtime;
mod source;

pub use accepted_tcp::EntryAcceptedTcpStream;
pub use auth::{
    EntryAuthConfig, EntryAuthDecision, EntryBearerPrincipal, EntryLocalTransport,
    EntryOperationCapability,
};
pub use config::{
    EntryCapabilityItem, EntryCapabilityView, EntryIdempotencyConfig, EntryIdentity, EntryScope,
    EntryTransportConfig,
};
pub use console::{
    EntryConsoleCapabilityRow, EntryConsoleDevice, EntryConsoleDeviceCreate,
    EntryConsoleDeviceKeyReport, EntryConsoleDeviceUpdate, EntryConsoleEvent, EntryConsoleKv,
    EntryConsoleLlmGateway, EntryConsoleLlmGatewayProtocol, EntryConsoleLlmGatewayRuleExport,
    EntryConsoleLlmGatewaySmokeCheck, EntryConsoleLlmGatewaySmokeRunReport,
    EntryConsoleMemoryBenchmarkBaseline, EntryConsoleMemoryBenchmarkClassCoverage,
    EntryConsoleMemoryBenchmarkFailure, EntryConsoleMemoryBenchmarkMissingClass,
    EntryConsoleMemoryBenchmarkPhaseJudge, EntryConsoleMemoryBenchmarkReport, EntryConsoleMetric,
    EntryConsoleOverview, EntryConsoleRuntimeShape, EntryConsoleRuntimeSkillEdit,
    EntryConsoleSession, EntryConsoleSkillDetail, EntryConsoleSkillList, EntryConsoleSkillMutation,
    EntryConsoleSkillSetEnabled, EntryConsoleSkillSummary, EntryConsoleState,
    EntryConsoleSystemInfo, EntryConsoleTransport, EntryConsoleTransportUpdate,
    EntryConsoleWorkbenchArchiveRestore, EntryConsoleWorkbenchBenchmarkWall,
    EntryConsoleWorkbenchFacetInspector, EntryConsoleWorkbenchProceduralEvolution,
    EntryConsoleWorkbenchProjectionInspector, EntryConsoleWorkbenchRecallInspector,
    EntryConsoleWorkbenchReport, EntryConsoleWorkbenchSkillRef, EntryConsoleWorkbenchSoulHealth,
    EntryConsoleWorkbenchStatus,
};
pub use error::EntryErrorKey;
pub use governance_model::{
    EntryGovernanceModelAuthMode, EntryGovernanceModelConfigUpdate, EntryGovernanceModelConfigView,
    EntryGovernanceModelExecutionBinding, EntryGovernanceModelProbePlan,
    EntryGovernanceModelProtocol,
};
pub use governance_model_client::{
    ConfiguredGovernanceLlmClient, GovernanceLlmHttpClientFactory, GovernanceModelConnectionProbe,
    GovernanceModelConnectionReport, HttpClientGovernanceModelConnectionProbe,
};
#[cfg(feature = "governance-model-client-reqwest")]
pub use governance_model_client::{
    ReqwestGovernanceLlmHttpClient, ReqwestGovernanceLlmHttpClientFactory,
    ReqwestGovernanceModelConnectionProbe,
};
pub use http_ingress::{
    ensure_loopback_host, ensure_loopback_origin, is_json_content_type, is_loopback_authority,
    is_loopback_origin, percent_decode_path_segment, percent_decode_query,
    read_accepted_tcp_http_request_head, read_authorized_http_request, read_http_request_head,
    validate_loopback_origin, EntryAuthorizedHttpRequest, EntryHttpAuthorization,
    EntryHttpIngressError, EntryHttpIngressErrorKind, EntryHttpIngressLimits, EntryHttpRequestHead,
};
pub use http_wire::{
    http_reason_phrase, write_http_rejection_and_close, write_http_response,
    write_http_streaming_head, EntryHttpResponse,
};
pub use idempotency::EntryIdempotencyCache;
pub use learning_service::{
    EnvironmentGovernanceCredentialResolver, GovernanceBindingSource, GovernanceCredentialRequest,
    GovernanceCredentialResolver, GovernanceProviderBinding, IdleReviewOffer,
    MemoryLearningAttachment, MemoryLearningAttachmentReport,
    MemoryLearningAttachmentStatusRequest, MemoryLearningService, MemoryLearningServiceBuilder,
    MemoryLearningServiceReport, MemoryLearningServiceStatusRequest, MemoryLearningUnavailable,
    MemoryLearningWorkerLimits, ResolvedGovernanceCredential,
};
pub use network_front::{
    EntryTcpDispatchOutcome, EntryTcpNetworkFront, EntryTcpNetworkFrontConfig,
};
pub use response::{EntryResponse, EntryResponseStatus};
pub use runtime::{
    entry_capability_view, EntryRuntime, EntryRuntimeBaseConfig, EntryRuntimeBudgetLease,
    EntryRuntimeBuilder, EntryRuntimeConfig, EntryRuntimeFactory, EntryRuntimeManager,
    EntryRuntimeScope,
};
pub use source::EntryTransportContext;

pub const fn entry_governance_model_client_compiled() -> bool {
    cfg!(feature = "governance-model-client-reqwest")
}
