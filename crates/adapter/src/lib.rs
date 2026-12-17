//! Protocol-neutral adapter contracts for Beetle Memory.

mod contract;
mod dispatch;
mod error;
mod payload;
mod policy;
pub mod transcript;
pub mod unified_transcript;

pub use contract::{
    AdapterAuthContext, AdapterCapabilityReportV2, AdapterCommand, AdapterEnvelope, AdapterEvent,
    AdapterGovernedProjectSafeReportV1, AdapterGovernedRecallSafeReportV1,
    AdapterGovernedSafeReportV1, AdapterLongTermPolicySafeReportV1,
    AdapterMutationOperationCapability, AdapterMutationReceiptV1, AdapterMutationReliability,
    AdapterOperation, AdapterProceduralLearningCapabilityBinding, AdapterProjectionAuditSummary,
    AdapterProjectionReport, AdapterProtocolBinding, AdapterProtocolCapabilityBinding,
    AdapterProtocolPrivacyBinding, AdapterProtocolRenderBudgetBinding, AdapterRequestIdentity,
    AdapterRequestIdentityError, AdapterRequestIdentityOwner, AdapterResponse, AdapterSdkReport,
    AdapterSource, AdapterTurnFinalizeReport, ExternalAiMemoryProtocolVersion, TransportKind,
    TransportMode,
};
pub use dispatch::{
    dispatch_adapter_command, dispatch_adapter_command_with_services, project_adapter_report,
    AdapterRuntimeServices,
};
pub use error::{AdapterError, AdapterErrorKey};
pub use payload::{
    decode_json_adapter_command, governed_adapter_json_command_schema,
    GovernedAdapterJsonCommandSchema,
};
pub use policy::{AdapterBudget, AdapterPolicy};
