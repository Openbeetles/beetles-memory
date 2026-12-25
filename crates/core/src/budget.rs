#[allow(unused_imports)]
use crate::compact_runtime::CompactSortExt;
use crate::feature_gate::{ProfileId, RoleFeature, TargetFeature};
use crate::memory::{
    MAX_EVIDENCE_DOCUMENT_FACET_LEXICAL_TERMS, MAX_GOVERNED_EVIDENCE_DOCUMENT_BODY_BYTES,
    MAX_GOVERNED_EVIDENCE_DOCUMENT_BYTES, MAX_GOVERNED_EVIDENCE_DOCUMENT_CHUNKS,
    MAX_GOVERNED_EVIDENCE_DOCUMENT_CHUNK_BYTES,
};
use crate::orchestrator::PressureLevel;
use crate::resource::{
    HostRuntimeResourceProbe, HostStorageObservation, RuntimeResourceProbe,
    RuntimeResourceProbeRegistration, RuntimeResourceProbeSource, RuntimeResourceSnapshot,
    RuntimeResourceSnapshotCache,
};
use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::sync::{Arc, Mutex, RwLock};

mod store_admission;
pub use store_admission::FilesystemHeadroom;
mod store_working_set;
pub use store_working_set::{EmbeddedWriteHeadroom, StoreWorkingSetBudget, VolatileMemoryHeadroom};

// Lexical postings consume the first half; the chunk-sized half reserves the owner/index/graph closure.
const EVIDENCE_DOCUMENT_KV_ENTRY_ENVELOPE_PER_DOCUMENT: usize =
    MAX_EVIDENCE_DOCUMENT_FACET_LEXICAL_TERMS + MAX_GOVERNED_EVIDENCE_DOCUMENT_CHUNKS + 1;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StaticPlatformManifest {
    pub manifest_id: String,
    pub profile: ProfileId,
    pub deployment_target: TargetFeature,
    pub deployment_role: RoleFeature,
    pub store_medium: RuntimeStoreMedium,
    pub memory_floor_bytes: u64,
    pub storage_floor_bytes: u64,
    pub notes: Vec<String>,
}

impl StaticPlatformManifest {
    pub fn for_profile(profile: ProfileId, store_medium: RuntimeStoreMedium) -> Self {
        let ceiling = profile_budget_ceiling(profile);
        Self {
            manifest_id: format!(
                "static-manifest:{}:{}",
                profile.as_str(),
                store_medium.as_str()
            ),
            profile,
            deployment_target: profile.target(),
            deployment_role: profile.role(),
            store_medium,
            memory_floor_bytes: ceiling.memory_floor_bytes,
            storage_floor_bytes: ceiling.storage_floor_bytes,
            notes: Vec::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeStoreMedium {
    VolatileMemory,
    PersistentFilesystem,
    EmbeddedFlash,
}

impl RuntimeStoreMedium {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::VolatileMemory => "volatile_memory",
            Self::PersistentFilesystem => "persistent_filesystem",
            Self::EmbeddedFlash => "embedded_flash",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ProviderModelContextLimit {
    pub provider: Option<String>,
    pub model: Option<String>,
    pub max_context_tokens: Option<usize>,
    pub max_prompt_chars: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimeBudgetInput {
    pub profile: ProfileId,
    pub resource_snapshot: RuntimeResourceSnapshot,
    pub static_platform_manifest: StaticPlatformManifest,
    pub provider_model_context_limit: Option<ProviderModelContextLimit>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryCoreBudget {
    pub profile_max_records: usize,
    pub recall_working_set_max_items: usize,
    pub long_term_scan_max_items: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphExpansionRuntimeBudget {
    pub max_hops: u8,
    pub max_seed_candidates: usize,
    pub max_expanded_candidates: usize,
    pub max_neighbors_per_candidate: usize,
    pub max_graph_nodes_loaded: usize,
    pub max_graph_edges_loaded: usize,
    pub max_backlinks_loaded: usize,
    pub compact_graph_node_limit: usize,
    pub compact_graph_edge_limit: usize,
    pub default_recall_multi_hop_allowed: bool,
    pub eval_recall_multi_hop_allowed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FacetRecallRuntimeBudget {
    pub max_query_facets: usize,
    pub max_facet_index_docs_read: usize,
    pub max_facet_anchor_candidates: usize,
    pub max_facet_expanded_candidates: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecallDeliveryRuntimeBudget {
    pub max_selected_candidates: usize,
    pub max_rendered_capsules: usize,
    pub max_capsule_chars: usize,
    pub max_loss_ledger_entries: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GovernedStateRuntimeBudget {
    pub max_validity_joins: usize,
    pub max_lineage_depth: usize,
    pub max_retained_long_term_revisions_per_owner: usize,
    pub max_retained_runtime_skill_owners_per_scope: usize,
    pub max_runtime_skill_lineage_depth: usize,
    pub max_agent_tool_experience_owners_per_subject: usize,
    pub max_agent_tool_experience_revisions_per_owner: usize,
    pub max_agent_tool_experience_evidence_refs_per_owner: usize,
    pub max_as_of_candidates: usize,
    pub max_obsolete_decisions: usize,
    pub max_procedural_candidates: usize,
    pub max_premises_per_skill: usize,
    pub max_premise_evidence_reads: usize,
    pub max_state_transitions_per_write: usize,
    pub max_subject_soul_manifest_entries: usize,
    pub max_subject_soul_revisions_per_generation: usize,
    pub max_subject_soul_generation_tombstones: usize,
    pub max_subject_soul_transaction_mutations: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvidenceDocumentRuntimeBudget {
    pub max_document_bytes: usize,
    pub max_document_body_bytes: usize,
    pub max_chunk_bytes: usize,
    pub max_chunks_per_document: usize,
    pub max_documents_per_transaction: usize,
    pub max_documents_per_read: usize,
    pub max_total_bytes_per_transaction: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoreRuntimeBudget {
    pub metric_source_max_items: usize,
    pub event_log_max_items: usize,
    pub kv_max_entries: usize,
    pub blob_max_bytes: usize,
    pub snapshot_max_bytes: usize,
    pub logical_namespace_max_bytes: usize,
    pub logical_key_max_bytes: usize,
    pub event_record_key_max_bytes: usize,
    pub export_max_bytes: usize,
    pub import_max_bytes: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdapterRuntimeBudget {
    pub http_header_max_bytes: usize,
    pub http_body_max_bytes: usize,
    pub wss_frame_max_bytes: usize,
    pub wss_max_subscriptions: usize,
    pub wss_session_max_frames: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectionSourceBudget {
    pub context_assembly_max_chars: usize,
    pub recent_messages_limit: usize,
    pub recall_candidate_max_items: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectionRenderBudget {
    pub system_block_max_chars: usize,
    pub provider_prompt_max_chars: Option<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MaintenanceBudget {
    pub user_input_max_chars: usize,
    pub user_input_max_bytes: usize,
    pub reply_input_max_chars: usize,
    pub reply_input_max_bytes: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeJobBudget {
    pub max_concurrent_jobs: usize,
    pub max_background_jobs: usize,
    pub maintenance_batch_max_items: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmGatewayBudget {
    pub runtime_cache_max_runtimes: usize,
    pub projection_render_max_chars: usize,
    pub recent_messages_limit: usize,
    pub maintenance_user_max_chars: usize,
    pub maintenance_reply_max_chars: usize,
    pub buffered_json_max_bytes: usize,
    pub stream_chunk_max_bytes: usize,
    pub stream_event_max_bytes: usize,
    pub stream_max_events: usize,
    pub response_body_max_bytes: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptGovernanceBudget {
    pub transcript_page_size: usize,
    pub host_refs_per_turn: usize,
    pub max_attrs_per_turn: usize,
    pub max_attrs_per_message: usize,
    pub redaction_items_per_page: usize,
    pub derived_refs_per_report: usize,
    pub repair_issues_per_report: usize,
    pub transcript_inline_text_max_bytes: usize,
    pub transcript_message_max_bytes: usize,
    pub transcript_index_max_bytes: usize,
    pub transcript_index_max_terms: usize,
    pub tool_payload_inline_max_bytes: usize,
    pub tool_payload_blob_max_bytes: usize,
    pub max_items_per_append_batch: usize,
}

impl TranscriptGovernanceBudget {
    /// Returns the single-source-of-truth profile ceiling transcript governance budget.
    pub const fn for_profile(profile: ProfileId) -> Self {
        profile_ceilings::profile_budget_ceiling(profile).transcript_governance_budget
    }
}

pub const MAX_TRANSCRIPT_QUERY_CURSOR_BYTES: usize = 4 * 1024;
pub const MAX_TRANSCRIPT_SEARCH_QUERY_BYTES: usize = 1024;
pub const MAX_TRANSCRIPT_SEARCH_QUERY_CHARS: usize = 512;
pub const MAX_TRANSCRIPT_SEARCH_TERMS: usize = 24;
pub const MAX_TRANSCRIPT_SEARCH_EXCERPT_CHARS: usize = 220;
pub const MAX_TRANSCRIPT_ACTIVITY_BUCKETS: usize = 42;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptQueryBudget {
    pub result_page_size: usize,
    pub query_max_bytes: usize,
    pub query_max_chars: usize,
    pub query_max_terms: usize,
    pub candidate_hydration_limit: usize,
    pub excerpt_max_chars: usize,
    pub activity_bucket_limit: usize,
    pub activity_total_span_max_secs: u64,
}

impl TranscriptGovernanceBudget {
    pub fn query_budget(self) -> TranscriptQueryBudget {
        TranscriptQueryBudget {
            result_page_size: self.transcript_page_size.max(1),
            query_max_bytes: MAX_TRANSCRIPT_SEARCH_QUERY_BYTES,
            query_max_chars: MAX_TRANSCRIPT_SEARCH_QUERY_CHARS,
            query_max_terms: MAX_TRANSCRIPT_SEARCH_TERMS,
            candidate_hydration_limit: self.transcript_page_size.saturating_mul(32).max(32),
            excerpt_max_chars: MAX_TRANSCRIPT_SEARCH_EXCERPT_CHARS,
            activity_bucket_limit: MAX_TRANSCRIPT_ACTIVITY_BUCKETS,
            activity_total_span_max_secs: 32 * 86_400,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VisualPerceptionRuntimeBudget {
    pub max_runtime_media_bytes: usize,
    pub max_frames_per_stream: usize,
    pub max_durable_media_bytes: usize,
    pub max_final_request_bytes: usize,
    pub max_ephemeral_messages: usize,
    pub max_ephemeral_text_bytes: usize,
    pub media_ttl_secs: u64,
    pub ephemeral_ttl_secs: u64,
    pub max_tracked_turns: usize,
    pub turn_state_ttl_secs: u64,
}

impl VisualPerceptionRuntimeBudget {
    pub const fn disabled() -> Self {
        Self {
            max_runtime_media_bytes: 0,
            max_frames_per_stream: 0,
            max_durable_media_bytes: 0,
            max_final_request_bytes: 0,
            max_ephemeral_messages: 0,
            max_ephemeral_text_bytes: 0,
            media_ttl_secs: 0,
            ephemeral_ttl_secs: 0,
            max_tracked_turns: 0,
            turn_state_ttl_secs: 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
// runtime-budget-public-surface: authority-only-report
pub struct RuntimeBudgetReport {
    pub report_id: String,
    pub profile: ProfileId,
    pub deployment_target: TargetFeature,
    pub deployment_role: RoleFeature,
    pub store_medium: RuntimeStoreMedium,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filesystem_headroom: Option<FilesystemHeadroom>,
    pub store_working_set: StoreWorkingSetBudget,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub volatile_memory_headroom: Option<VolatileMemoryHeadroom>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub embedded_write_headroom: Option<EmbeddedWriteHeadroom>,
    pub resource_snapshot: RuntimeResourceSnapshot,
    pub static_platform_manifest: StaticPlatformManifest,
    pub provider_model_context_limit: Option<ProviderModelContextLimit>,
    pub memory_core_budget: MemoryCoreBudget,
    pub graph_expansion_budget: GraphExpansionRuntimeBudget,
    pub facet_recall_budget: FacetRecallRuntimeBudget,
    pub recall_delivery_budget: RecallDeliveryRuntimeBudget,
    pub governed_state_budget: GovernedStateRuntimeBudget,
    pub evidence_document_budget: EvidenceDocumentRuntimeBudget,
    pub store_budget: StoreRuntimeBudget,
    pub adapter_budget: AdapterRuntimeBudget,
    pub projection_source_budget: ProjectionSourceBudget,
    pub projection_render_budget: ProjectionRenderBudget,
    pub maintenance_budget: MaintenanceBudget,
    pub runtime_job_budget: RuntimeJobBudget,
    pub llm_gateway_budget: LlmGatewayBudget,
    pub transcript_governance_budget: TranscriptGovernanceBudget,
    pub visual_perception_budget: VisualPerceptionRuntimeBudget,
    pub limited_by: Vec<String>,
    pub unavailable_reasons: Vec<String>,
}

/// A valid resource admission is no longer current. Obtain a new budget and
/// replan through its owner; this never authorizes reuse of the rejected plan.
/// Identity corruption and foreign Store authority are deliberately not variants.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum RuntimeBudgetReadmissionRequired {
    #[error("runtime budget report is stale or expired")]
    StaleOrExpired,
    #[error("transaction admission is not the current exact runtime authority report")]
    Superseded,
}

impl RuntimeBudgetReport {
    #[inline(never)]
    pub fn validate_for_admission(&self, now_secs: u64) -> Result<()> {
        let mut expected = Box::new(self.clone());
        finalize_runtime_budget_report_id_in_place(&mut expected);
        if expected.report_id != self.report_id {
            return Err(Error::config(
                "runtime_budget_admission",
                "runtime budget report identity does not cover its payload",
            ));
        }
        if self.resource_snapshot.stale || self.resource_snapshot.is_expired(now_secs) {
            return Err(Error::Other {
                stage: "runtime_budget_admission",
                source: Box::new(RuntimeBudgetReadmissionRequired::StaleOrExpired),
            });
        }
        Ok(())
    }
}

#[cfg(feature = "nonproduction-replay-harness")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BenchmarkStoreCapacityExtension {
    report_id: String,
    capacity: StoreRuntimeBudget,
}

#[cfg(feature = "nonproduction-replay-harness")]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NonproductionRuntimeBudgetLimits {
    graph_expansion_budget: Option<GraphExpansionRuntimeBudget>,
    facet_recall_budget: Option<FacetRecallRuntimeBudget>,
    recall_delivery_budget: Option<RecallDeliveryRuntimeBudget>,
    transcript_governance_budget: Option<TranscriptGovernanceBudget>,
    store_budget_limit: Option<StoreRuntimeBudget>,
}

#[cfg(feature = "nonproduction-replay-harness")]
impl NonproductionRuntimeBudgetLimits {
    pub const fn new() -> Self {
        Self {
            graph_expansion_budget: None,
            facet_recall_budget: None,
            recall_delivery_budget: None,
            transcript_governance_budget: None,
            store_budget_limit: None,
        }
    }

    pub fn try_with_graph_expansion_budget(
        mut self,
        budget: GraphExpansionRuntimeBudget,
    ) -> Result<Self> {
        validate_graph_expansion_budget(budget)?;
        self.graph_expansion_budget = Some(budget);
        Ok(self)
    }

    pub fn try_with_facet_recall_budget(
        mut self,
        budget: FacetRecallRuntimeBudget,
    ) -> Result<Self> {
        validate_facet_recall_budget(budget)?;
        self.facet_recall_budget = Some(budget);
        Ok(self)
    }

    pub fn try_with_recall_delivery_budget(
        mut self,
        budget: RecallDeliveryRuntimeBudget,
    ) -> Result<Self> {
        validate_recall_delivery_budget(budget)?;
        self.recall_delivery_budget = Some(budget);
        Ok(self)
    }

    pub fn try_with_transcript_governance_budget(
        mut self,
        budget: TranscriptGovernanceBudget,
    ) -> Result<Self> {
        validate_transcript_governance_budget(budget)?;
        self.transcript_governance_budget = Some(budget);
        Ok(self)
    }

    pub fn try_with_store_budget_limit(mut self, budget: StoreRuntimeBudget) -> Result<Self> {
        validate_store_budget(budget, "runtime_budget_nonproduction_limits")?;
        self.store_budget_limit = Some(budget);
        Ok(self)
    }

    fn validate(&self) -> Result<()> {
        if let Some(budget) = self.graph_expansion_budget {
            validate_graph_expansion_budget(budget)?;
        }
        if let Some(budget) = self.facet_recall_budget {
            validate_facet_recall_budget(budget)?;
        }
        if let Some(budget) = self.recall_delivery_budget {
            validate_recall_delivery_budget(budget)?;
        }
        if let Some(budget) = self.transcript_governance_budget {
            validate_transcript_governance_budget(budget)?;
        }
        if let Some(budget) = self.store_budget_limit {
            validate_store_budget(budget, "runtime_budget_nonproduction_limits")?;
        }
        Ok(())
    }
}

#[cfg(feature = "nonproduction-replay-harness")]
impl BenchmarkStoreCapacityExtension {
    pub fn try_new(report: &RuntimeBudgetReport, capacity: StoreRuntimeBudget) -> Result<Self> {
        validate_store_budget(capacity, "runtime_budget_benchmark_capacity")?;
        if !store_budget_is_at_least(capacity, report.store_budget) {
            return Err(Error::config(
                "runtime_budget_benchmark_capacity",
                "capacity_is_below_runtime_store_budget",
            ));
        }
        Ok(Self {
            report_id: report.report_id.clone(),
            capacity,
        })
    }

    pub fn report_id(&self) -> &str {
        &self.report_id
    }

    pub const fn capacity(&self) -> StoreRuntimeBudget {
        self.capacity
    }
}

#[derive(Debug)]
pub struct RuntimeBudgetAuthority {
    profile: ProfileId,
    static_platform_manifest: StaticPlatformManifest,
    provider_model_context_limit: Option<ProviderModelContextLimit>,
    probe_registration: RuntimeResourceProbeRegistration,
    compile_mode: RuntimeBudgetCompileMode,
    admission_store_ceiling: StoreRuntimeBudget,
    volatile_sample_clock: store_admission::VolatileSampleClock,
    refresh_guard: Mutex<()>,
    state: RwLock<Box<RuntimeBudgetAuthorityState>>,
}

#[derive(Debug)]
struct RuntimeBudgetAuthorityState {
    resource_cache: RuntimeResourceSnapshotCache,
    sample_started_at: Option<std::time::Instant>,
    report: Arc<RuntimeBudgetReport>,
}

#[derive(Clone, Debug)]
enum RuntimeBudgetCompileMode {
    Production,
    #[cfg(feature = "nonproduction-replay-harness")]
    Nonproduction(Box<NonproductionRuntimeBudgetLimits>),
}

impl RuntimeBudgetAuthority {
    pub fn with_host_probe(
        profile: ProfileId,
        static_platform_manifest: StaticPlatformManifest,
        provider_model_context_limit: Option<ProviderModelContextLimit>,
        probe: HostRuntimeResourceProbe,
        now_secs: u64,
    ) -> Result<Self> {
        Self::new_with_mode(
            profile,
            static_platform_manifest,
            provider_model_context_limit,
            RuntimeResourceProbeRegistration::host(probe),
            RuntimeBudgetCompileMode::Production,
            now_secs,
        )
    }

    pub fn with_default_host_probe(
        profile: ProfileId,
        static_platform_manifest: StaticPlatformManifest,
        provider_model_context_limit: Option<ProviderModelContextLimit>,
        now_secs: u64,
    ) -> Result<Self> {
        Self::with_host_probe(
            profile,
            static_platform_manifest,
            provider_model_context_limit,
            HostRuntimeResourceProbe::for_volatile_memory(),
            now_secs,
        )
    }

    pub fn with_firmware_probe(
        profile: ProfileId,
        static_platform_manifest: StaticPlatformManifest,
        provider_model_context_limit: Option<ProviderModelContextLimit>,
        probe: Arc<dyn RuntimeResourceProbe>,
        now_secs: u64,
    ) -> Result<Self> {
        Self::new_with_mode(
            profile,
            static_platform_manifest,
            provider_model_context_limit,
            RuntimeResourceProbeRegistration::firmware(probe),
            RuntimeBudgetCompileMode::Production,
            now_secs,
        )
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    pub fn with_default_probe_nonproduction(
        profile: ProfileId,
        static_platform_manifest: StaticPlatformManifest,
        provider_model_context_limit: Option<ProviderModelContextLimit>,
        limits: NonproductionRuntimeBudgetLimits,
        now_secs: u64,
    ) -> Result<Self> {
        limits.validate()?;
        let probe_registration = default_probe_registration(profile, &static_platform_manifest)?;
        Self::new_with_mode(
            profile,
            static_platform_manifest,
            provider_model_context_limit,
            probe_registration,
            RuntimeBudgetCompileMode::Nonproduction(Box::new(limits)),
            now_secs,
        )
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    pub fn with_nonproduction_host_probe(
        profile: ProfileId,
        static_platform_manifest: StaticPlatformManifest,
        provider_model_context_limit: Option<ProviderModelContextLimit>,
        probe: Arc<dyn RuntimeResourceProbe>,
        limits: NonproductionRuntimeBudgetLimits,
        now_secs: u64,
    ) -> Result<Self> {
        limits.validate()?;
        let host_storage_observation =
            host_storage_observation_for_medium(static_platform_manifest.store_medium)?;
        Self::new_with_mode(
            profile,
            static_platform_manifest,
            provider_model_context_limit,
            RuntimeResourceProbeRegistration::nonproduction_host(probe, host_storage_observation),
            RuntimeBudgetCompileMode::Nonproduction(Box::new(limits)),
            now_secs,
        )
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    pub fn with_nonproduction_firmware_probe(
        profile: ProfileId,
        static_platform_manifest: StaticPlatformManifest,
        provider_model_context_limit: Option<ProviderModelContextLimit>,
        probe: Arc<dyn RuntimeResourceProbe>,
        limits: NonproductionRuntimeBudgetLimits,
        now_secs: u64,
    ) -> Result<Self> {
        limits.validate()?;
        Self::new_with_mode(
            profile,
            static_platform_manifest,
            provider_model_context_limit,
            RuntimeResourceProbeRegistration::firmware(probe),
            RuntimeBudgetCompileMode::Nonproduction(Box::new(limits)),
            now_secs,
        )
    }

    fn new_with_mode(
        profile: ProfileId,
        static_platform_manifest: StaticPlatformManifest,
        provider_model_context_limit: Option<ProviderModelContextLimit>,
        probe_registration: RuntimeResourceProbeRegistration,
        compile_mode: RuntimeBudgetCompileMode,
        now_secs: u64,
    ) -> Result<Self> {
        validate_authority_configuration(profile, &static_platform_manifest, &probe_registration)?;
        let volatile_sample_clock = store_admission::VolatileSampleClock::new(
            static_platform_manifest.store_medium,
            &probe_registration,
        );
        let sample_started_at = volatile_sample_clock.mark();
        let snapshot = probe_registration
            .probe_snapshot(now_secs)
            .map_err(|error| {
                Error::config(
                    "runtime_budget_resource_probe",
                    format!("probe_failed:{error}"),
                )
            })?;
        validate_authority_snapshot(
            profile,
            probe_registration.attested_source(),
            static_platform_manifest.store_medium,
            &snapshot,
            now_secs,
        )?;
        let report = compile_authority_report(
            profile,
            &static_platform_manifest,
            provider_model_context_limit.as_ref(),
            &compile_mode,
            snapshot.clone(),
            None,
        );
        let admission_store_ceiling = report.store_budget;
        Ok(Self {
            profile,
            static_platform_manifest,
            provider_model_context_limit,
            probe_registration,
            compile_mode,
            admission_store_ceiling,
            volatile_sample_clock,
            refresh_guard: Mutex::new(()),
            state: RwLock::new(Box::new(RuntimeBudgetAuthorityState {
                sample_started_at: sample_started_at
                    .filter(|_| snapshot.observed_at_unix_secs == now_secs),
                resource_cache: RuntimeResourceSnapshotCache::new(snapshot),
                report: Arc::from(report),
            })),
        })
    }

    pub const fn profile(&self) -> ProfileId {
        self.profile
    }

    pub const fn admission_store_ceiling(&self) -> StoreRuntimeBudget {
        self.admission_store_ceiling
    }

    pub fn current_report(&self, now_secs: u64) -> RuntimeBudgetReport {
        (*self.current_report_shared(now_secs)).clone()
    }

    /// Inspect the current receipt without running a probe. A Store that
    /// already holds its operation lock can require fresh external admission.
    pub fn cached_report_shared(&self, now_secs: u64) -> Option<Arc<RuntimeBudgetReport>> {
        let state = self.state.read().unwrap_or_else(|error| error.into_inner());
        (!state.resource_cache.requires_refresh(now_secs)).then(|| Arc::clone(&state.report))
    }

    /// Return the immutable report for this observation. Readers pin the
    /// original generation while a subsequent refresh publishes a new one.
    pub fn current_report_shared(&self, now_secs: u64) -> Arc<RuntimeBudgetReport> {
        if let Some(report) = self.cached_report_shared(now_secs) {
            return report;
        }

        let _refresh_guard = self
            .refresh_guard
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Some(report) = self.cached_report_shared(now_secs) {
            return report;
        }

        let sample_started_at = self.volatile_sample_clock.mark();
        let snapshot = self
            .probe_registration
            .probe_snapshot(now_secs)
            .and_then(|snapshot| {
                validate_authority_snapshot(
                    self.profile,
                    self.probe_registration.attested_source(),
                    self.static_platform_manifest.store_medium,
                    &snapshot,
                    now_secs,
                )?;
                Ok(snapshot)
            })
            .unwrap_or_else(|error| {
                RuntimeResourceSnapshot::unavailable(
                    now_secs,
                    self.probe_registration.attested_source(),
                    crate::resource::RuntimeResourceUnavailableReason::ProbeFailed,
                )
                .with_unavailable_detail(format!("automatic_refresh_failed:{error}"))
            });
        let report: Arc<_> = Arc::from(self.compile_report_boxed(snapshot.clone()));
        let out = Arc::clone(&report);
        let mut state = self
            .state
            .write()
            .unwrap_or_else(|error| error.into_inner());
        state.sample_started_at =
            sample_started_at.filter(|_| snapshot.observed_at_unix_secs == now_secs);
        state.resource_cache.replace(snapshot);
        state.report = report;
        out
    }

    pub fn current_snapshot(&self, now_secs: u64) -> RuntimeResourceSnapshot {
        {
            let state = self.state.read().unwrap_or_else(|error| error.into_inner());
            if !state.resource_cache.requires_refresh(now_secs) {
                return state.report.resource_snapshot.clone();
            }
        }
        self.current_report_shared(now_secs)
            .resource_snapshot
            .clone()
    }

    pub fn refresh(&self, now_secs: u64) -> Result<RuntimeBudgetReport> {
        self.refresh_shared(now_secs)
            .map(|report| (*report).clone())
    }

    #[inline(never)]
    pub fn refresh_shared(&self, now_secs: u64) -> Result<Arc<RuntimeBudgetReport>> {
        let _refresh_guard = self
            .refresh_guard
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let sample_started_at = self.volatile_sample_clock.mark();
        let snapshot = self
            .probe_registration
            .probe_snapshot(now_secs)
            .map_err(|error| {
                Error::config(
                    "runtime_budget_resource_probe",
                    format!("probe_failed:{error}"),
                )
            })?;
        validate_authority_snapshot(
            self.profile,
            self.probe_registration.attested_source(),
            self.static_platform_manifest.store_medium,
            &snapshot,
            now_secs,
        )?;
        let report = Arc::from(self.compile_report_boxed(snapshot.clone()));
        let mut state = self
            .state
            .write()
            .unwrap_or_else(|error| error.into_inner());
        state.sample_started_at =
            sample_started_at.filter(|_| snapshot.observed_at_unix_secs == now_secs);
        state.resource_cache.replace(snapshot);
        state.report = Arc::clone(&report);
        Ok(report)
    }

    #[inline(never)]
    fn compile_report_boxed(&self, snapshot: RuntimeResourceSnapshot) -> Box<RuntimeBudgetReport> {
        compile_authority_report(
            self.profile,
            &self.static_platform_manifest,
            self.provider_model_context_limit.as_ref(),
            &self.compile_mode,
            snapshot,
            Some(self.admission_store_ceiling),
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionTranscriptRetentionPolicy {
    pub max_recent_turns: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionSummaryRetentionPolicy {
    pub refresh_after_turns: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaneQuotaPolicy {
    pub plane: String,
    pub max_records: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoreCompactionPolicy {
    pub store_snapshot_max_bytes: usize,
    pub compact_when_pressure: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MutationOperationReceiptRetentionPolicy {
    PinnedUntilCapacity,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MutationOperationReceiptCapacityExhaustion {
    FailClosed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MutationOperationReceiptQuota {
    pub retention: MutationOperationReceiptRetentionPolicy,
    pub automatic_eviction: bool,
    pub capacity_exhaustion: MutationOperationReceiptCapacityExhaustion,
    pub durable_json_entries_per_operation: usize,
    pub durable_events_per_operation: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeRetentionQuotaReport {
    pub owner: String,
    pub session_transcript: SessionTranscriptRetentionPolicy,
    pub session_summary: SessionSummaryRetentionPolicy,
    pub long_term_quota: PlaneQuotaPolicy,
    pub archive_quota: PlaneQuotaPolicy,
    pub procedural_quota: PlaneQuotaPolicy,
    pub private_garden_quota: PlaneQuotaPolicy,
    pub compaction: StoreCompactionPolicy,
    pub mutation_operation_receipts: MutationOperationReceiptQuota,
    pub migration_import_pressure_report: bool,
    pub host_direct_deletion_allowed: Option<bool>,
    pub fail_closed_repair: bool,
}

impl RuntimeBudgetReport {
    pub fn projection_render_chars_for_request(
        &self,
        request_system_max_len: usize,
        provider_limit: Option<&ProviderModelContextLimit>,
    ) -> usize {
        let mut limit = self.projection_render_budget.system_block_max_chars;
        if request_system_max_len > 0 {
            limit = limit.min(request_system_max_len);
        }
        if let Some(provider_limit) = provider_limit {
            if let Some(max_prompt_chars) = provider_limit.max_prompt_chars {
                limit = limit.min(max_prompt_chars);
            }
        }
        limit.max(1)
    }

    pub fn retention_quota_report(&self) -> RuntimeRetentionQuotaReport {
        let max_records = self.memory_core_budget.profile_max_records.max(1);
        let recent_turns = self
            .projection_source_budget
            .recent_messages_limit
            .saturating_mul(2)
            .max(1);
        RuntimeRetentionQuotaReport {
            owner: "sdk.runtime".to_string(),
            session_transcript: SessionTranscriptRetentionPolicy {
                max_recent_turns: recent_turns,
            },
            session_summary: SessionSummaryRetentionPolicy {
                refresh_after_turns: self.runtime_job_budget.maintenance_batch_max_items.max(1),
            },
            long_term_quota: PlaneQuotaPolicy {
                plane: "long_term".to_string(),
                max_records,
            },
            archive_quota: PlaneQuotaPolicy {
                plane: "archive".to_string(),
                max_records: max_records / 2,
            },
            procedural_quota: PlaneQuotaPolicy {
                plane: "procedural".to_string(),
                max_records,
            },
            private_garden_quota: PlaneQuotaPolicy {
                plane: "private_garden".to_string(),
                max_records: max_records / 4,
            },
            compaction: StoreCompactionPolicy {
                store_snapshot_max_bytes: self.store_budget.snapshot_max_bytes,
                compact_when_pressure: !self.limited_by.is_empty(),
            },
            mutation_operation_receipts: MutationOperationReceiptQuota {
                retention: MutationOperationReceiptRetentionPolicy::PinnedUntilCapacity,
                automatic_eviction: false,
                capacity_exhaustion: MutationOperationReceiptCapacityExhaustion::FailClosed,
                durable_json_entries_per_operation: 2,
                durable_events_per_operation: 2,
            },
            migration_import_pressure_report: true,
            host_direct_deletion_allowed: None,
            fail_closed_repair: true,
        }
    }
}

#[inline(never)]
fn compile_runtime_budget_inner_boxed(input: Box<RuntimeBudgetInput>) -> Box<RuntimeBudgetReport> {
    let ceiling = profile_budget_ceiling(input.profile);
    let mut limited_by = Vec::new();
    let mut unavailable_reasons = Vec::new();
    if let Some(reason) = input.resource_snapshot.unavailable_reason {
        unavailable_reasons.push(reason.as_str().to_string());
        limited_by.push("runtime_resource_snapshot_unavailable".to_string());
    }
    if input.resource_snapshot.stale {
        limited_by.push("runtime_resource_snapshot_stale".to_string());
    }
    let pressure = input.resource_snapshot.pressure;
    if pressure != PressureLevel::Normal {
        limited_by.push(format!("resource_pressure:{}", pressure.as_str()));
    }
    let memory_scale = memory_scale(&input.resource_snapshot, &input.static_platform_manifest);
    if input.static_platform_manifest.deployment_target == TargetFeature::Esp
        && input.resource_snapshot.memory_available_bytes.is_none()
        && input.resource_snapshot.internal_heap_free_bytes.is_some()
        && input.resource_snapshot.psram_total_bytes.is_none()
    {
        limited_by.push("esp_no_psram".to_string());
    }
    if memory_scale < 100 {
        limited_by.push(format!("memory_scale:{memory_scale}"));
    }
    let storage_scale = storage_scale(&input.resource_snapshot, &input.static_platform_manifest);
    if input.static_platform_manifest.store_medium != RuntimeStoreMedium::VolatileMemory
        && storage_scale < 100
    {
        limited_by.push(format!("storage_scale:{storage_scale}"));
    }
    let pressure_scale = pressure_scale(pressure);
    let source_scale = memory_scale.min(pressure_scale);
    let store_scale = match input.static_platform_manifest.store_medium {
        RuntimeStoreMedium::VolatileMemory => memory_scale.min(pressure_scale),
        RuntimeStoreMedium::PersistentFilesystem => storage_scale.min(pressure_scale),
        RuntimeStoreMedium::EmbeddedFlash => memory_scale.min(storage_scale).min(pressure_scale),
    };
    let render_provider_cap = input
        .provider_model_context_limit
        .as_ref()
        .and_then(|limit| limit.max_prompt_chars);
    if render_provider_cap.is_some() {
        limited_by.push("provider_model_context_limit".to_string());
    }

    let memory_core_budget = MemoryCoreBudget {
        profile_max_records: scale_usize(
            ceiling.memory_core_budget.profile_max_records,
            source_scale,
        )
        .max(ceiling.p0_min_records),
        recall_working_set_max_items: scale_usize(
            ceiling.memory_core_budget.recall_working_set_max_items,
            source_scale,
        )
        .max(ceiling.p0_min_recall_items),
        long_term_scan_max_items: scale_usize(
            ceiling.memory_core_budget.long_term_scan_max_items,
            source_scale,
        )
        .max(ceiling.p0_min_recall_items),
    };
    let graph_expansion_budget = GraphExpansionRuntimeBudget {
        max_hops: ceiling.graph_expansion_budget.max_hops.clamp(1, 2),
        max_seed_candidates: scale_usize(
            ceiling.graph_expansion_budget.max_seed_candidates,
            source_scale,
        )
        .max(ceiling.p0_min_recall_items),
        max_expanded_candidates: scale_usize(
            ceiling.graph_expansion_budget.max_expanded_candidates,
            source_scale,
        )
        .max(ceiling.p0_min_recall_items),
        max_neighbors_per_candidate: scale_usize(
            ceiling.graph_expansion_budget.max_neighbors_per_candidate,
            source_scale,
        )
        .max(1),
        max_graph_nodes_loaded: scale_usize(
            ceiling.graph_expansion_budget.max_graph_nodes_loaded,
            source_scale,
        )
        .max(ceiling.p0_min_recall_items),
        max_graph_edges_loaded: scale_usize(
            ceiling.graph_expansion_budget.max_graph_edges_loaded,
            source_scale,
        )
        .max(ceiling.p0_min_recall_items),
        max_backlinks_loaded: scale_usize(
            ceiling.graph_expansion_budget.max_backlinks_loaded,
            source_scale,
        )
        .max(ceiling.p0_min_recall_items),
        compact_graph_node_limit: scale_usize(
            ceiling.graph_expansion_budget.compact_graph_node_limit,
            source_scale,
        )
        .max(1),
        compact_graph_edge_limit: scale_usize(
            ceiling.graph_expansion_budget.compact_graph_edge_limit,
            source_scale,
        )
        .max(1),
        default_recall_multi_hop_allowed: ceiling
            .graph_expansion_budget
            .default_recall_multi_hop_allowed,
        eval_recall_multi_hop_allowed: ceiling.graph_expansion_budget.eval_recall_multi_hop_allowed,
    };
    let facet_recall_budget = FacetRecallRuntimeBudget {
        max_query_facets: scale_usize(ceiling.facet_recall_budget.max_query_facets, source_scale)
            .max(ceiling.p0_min_recall_items),
        max_facet_index_docs_read: scale_usize(
            ceiling.facet_recall_budget.max_facet_index_docs_read,
            source_scale,
        )
        .max(ceiling.p0_min_recall_items),
        max_facet_anchor_candidates: scale_usize(
            ceiling.facet_recall_budget.max_facet_anchor_candidates,
            source_scale,
        )
        .max(ceiling.p0_min_recall_items),
        max_facet_expanded_candidates: scale_usize(
            ceiling.facet_recall_budget.max_facet_expanded_candidates,
            source_scale,
        )
        .max(ceiling.p0_min_recall_items),
    };
    let recall_delivery_budget = RecallDeliveryRuntimeBudget {
        max_selected_candidates: scale_usize(
            ceiling.recall_delivery_budget.max_selected_candidates,
            source_scale,
        )
        .max(ceiling.p0_min_recall_items),
        max_rendered_capsules: scale_usize(
            ceiling.recall_delivery_budget.max_rendered_capsules,
            source_scale,
        )
        .max(1),
        max_capsule_chars: scale_usize(
            ceiling.recall_delivery_budget.max_capsule_chars,
            source_scale,
        )
        .max(128),
        max_loss_ledger_entries: scale_usize(
            ceiling.recall_delivery_budget.max_loss_ledger_entries,
            source_scale,
        )
        .max(1),
    };
    let governed_state_budget = GovernedStateRuntimeBudget {
        max_validity_joins: scale_usize(
            ceiling.governed_state_budget.max_validity_joins,
            source_scale,
        )
        .max(1),
        max_lineage_depth: scale_usize(
            ceiling.governed_state_budget.max_lineage_depth,
            source_scale,
        )
        .max(1),
        max_retained_long_term_revisions_per_owner: scale_usize(
            ceiling
                .governed_state_budget
                .max_retained_long_term_revisions_per_owner,
            source_scale,
        )
        .max(1),
        max_retained_runtime_skill_owners_per_scope: scale_usize(
            ceiling
                .governed_state_budget
                .max_retained_runtime_skill_owners_per_scope,
            source_scale,
        )
        .max(1),
        max_runtime_skill_lineage_depth: scale_usize(
            ceiling
                .governed_state_budget
                .max_runtime_skill_lineage_depth,
            source_scale,
        )
        .max(1),
        max_agent_tool_experience_owners_per_subject: scale_usize(
            ceiling
                .governed_state_budget
                .max_agent_tool_experience_owners_per_subject,
            source_scale,
        )
        .max(1),
        max_agent_tool_experience_revisions_per_owner: scale_usize(
            ceiling
                .governed_state_budget
                .max_agent_tool_experience_revisions_per_owner,
            source_scale,
        )
        .max(1),
        max_agent_tool_experience_evidence_refs_per_owner: scale_usize(
            ceiling
                .governed_state_budget
                .max_agent_tool_experience_evidence_refs_per_owner,
            source_scale,
        )
        .max(1),
        max_as_of_candidates: scale_usize(
            ceiling.governed_state_budget.max_as_of_candidates,
            source_scale,
        )
        .max(1),
        max_obsolete_decisions: scale_usize(
            ceiling.governed_state_budget.max_obsolete_decisions,
            source_scale,
        )
        .max(1),
        max_procedural_candidates: scale_usize(
            ceiling.governed_state_budget.max_procedural_candidates,
            source_scale,
        )
        .max(1),
        max_premises_per_skill: scale_usize(
            ceiling.governed_state_budget.max_premises_per_skill,
            source_scale,
        )
        .max(1),
        max_premise_evidence_reads: scale_usize(
            ceiling.governed_state_budget.max_premise_evidence_reads,
            source_scale,
        )
        .max(1),
        max_state_transitions_per_write: scale_usize(
            ceiling
                .governed_state_budget
                .max_state_transitions_per_write,
            source_scale,
        )
        .max(1),
        max_subject_soul_manifest_entries: scale_usize(
            ceiling
                .governed_state_budget
                .max_subject_soul_manifest_entries,
            source_scale,
        )
        .max(8),
        max_subject_soul_revisions_per_generation: scale_usize(
            ceiling
                .governed_state_budget
                .max_subject_soul_revisions_per_generation,
            source_scale,
        )
        .max(1),
        max_subject_soul_generation_tombstones: scale_usize(
            ceiling
                .governed_state_budget
                .max_subject_soul_generation_tombstones,
            source_scale,
        )
        .max(1),
        max_subject_soul_transaction_mutations: scale_usize(
            ceiling
                .governed_state_budget
                .max_subject_soul_transaction_mutations,
            source_scale,
        )
        .max(8),
    };
    let store_budget = StoreRuntimeBudget {
        metric_source_max_items: scale_usize(
            ceiling.store_budget.metric_source_max_items,
            store_scale,
        )
        .max(1),
        event_log_max_items: scale_usize(ceiling.store_budget.event_log_max_items, store_scale)
            .max(ceiling.p0_min_events),
        kv_max_entries: scale_usize(ceiling.store_budget.kv_max_entries, store_scale)
            .max(ceiling.p0_min_records),
        blob_max_bytes: scale_usize(ceiling.store_budget.blob_max_bytes, store_scale)
            .max(ceiling.p0_min_blob_bytes),
        snapshot_max_bytes: scale_usize(ceiling.store_budget.snapshot_max_bytes, store_scale)
            .max(ceiling.p0_min_snapshot_bytes),
        logical_namespace_max_bytes: ceiling.store_budget.logical_namespace_max_bytes,
        logical_key_max_bytes: scale_usize(ceiling.store_budget.logical_key_max_bytes, store_scale)
            .max(128),
        event_record_key_max_bytes: scale_usize(
            ceiling.store_budget.event_record_key_max_bytes,
            store_scale,
        )
        .max(128),
        export_max_bytes: scale_usize(ceiling.store_budget.export_max_bytes, store_scale)
            .max(ceiling.p0_min_snapshot_bytes),
        import_max_bytes: scale_usize(ceiling.store_budget.import_max_bytes, store_scale)
            .max(ceiling.p0_min_snapshot_bytes),
    };
    let adapter_budget = AdapterRuntimeBudget {
        http_header_max_bytes: ceiling.adapter_budget.http_header_max_bytes,
        http_body_max_bytes: scale_usize(ceiling.adapter_budget.http_body_max_bytes, source_scale)
            .max(ceiling.p0_min_http_body_bytes),
        wss_frame_max_bytes: scale_usize(ceiling.adapter_budget.wss_frame_max_bytes, source_scale)
            .max(ceiling.p0_min_wss_frame_bytes),
        wss_max_subscriptions: scale_usize(
            ceiling.adapter_budget.wss_max_subscriptions,
            source_scale,
        )
        .max(1),
        wss_session_max_frames: scale_usize(
            ceiling.adapter_budget.wss_session_max_frames,
            source_scale,
        )
        .max(4),
    };
    let projection_source_budget = ProjectionSourceBudget {
        context_assembly_max_chars: scale_usize(
            ceiling.projection_source_budget.context_assembly_max_chars,
            source_scale,
        )
        .max(ceiling.p0_min_projection_source_chars),
        recent_messages_limit: scale_usize(
            ceiling.projection_source_budget.recent_messages_limit,
            source_scale,
        )
        .max(1),
        recall_candidate_max_items: scale_usize(
            ceiling.projection_source_budget.recall_candidate_max_items,
            source_scale,
        )
        .max(1),
    };
    let render_max = scale_usize(
        ceiling.projection_render_budget.system_block_max_chars,
        pressure_scale,
    )
    .max(ceiling.p0_min_projection_render_chars);
    let projection_render_budget = ProjectionRenderBudget {
        system_block_max_chars: render_provider_cap.map_or(render_max, |cap| render_max.min(cap)),
        provider_prompt_max_chars: render_provider_cap,
    };
    let maintenance_budget = MaintenanceBudget {
        user_input_max_chars: scale_usize(
            ceiling.maintenance_budget.user_input_max_chars,
            source_scale,
        )
        .max(ceiling.p0_min_maintenance_chars),
        user_input_max_bytes: scale_usize(
            ceiling.maintenance_budget.user_input_max_bytes,
            source_scale,
        )
        .max(ceiling.p0_min_maintenance_bytes),
        reply_input_max_chars: scale_usize(
            ceiling.maintenance_budget.reply_input_max_chars,
            source_scale,
        )
        .max(ceiling.p0_min_maintenance_chars),
        reply_input_max_bytes: scale_usize(
            ceiling.maintenance_budget.reply_input_max_bytes,
            source_scale,
        )
        .max(ceiling.p0_min_maintenance_bytes),
    };
    let runtime_job_budget = RuntimeJobBudget {
        max_concurrent_jobs: scale_usize(
            ceiling.runtime_job_budget.max_concurrent_jobs,
            source_scale,
        )
        .max(1),
        max_background_jobs: scale_usize(
            ceiling.runtime_job_budget.max_background_jobs,
            source_scale,
        )
        .max(1),
        maintenance_batch_max_items: scale_usize(
            ceiling.runtime_job_budget.maintenance_batch_max_items,
            source_scale,
        )
        .max(1),
    };
    let llm_gateway_budget = LlmGatewayBudget {
        runtime_cache_max_runtimes: scale_usize(
            ceiling.llm_gateway_budget.runtime_cache_max_runtimes,
            source_scale,
        )
        .max(1),
        projection_render_max_chars: projection_render_budget.system_block_max_chars,
        recent_messages_limit: projection_source_budget.recent_messages_limit,
        maintenance_user_max_chars: maintenance_budget.user_input_max_chars,
        maintenance_reply_max_chars: maintenance_budget.reply_input_max_chars,
        buffered_json_max_bytes: scale_usize(
            ceiling.llm_gateway_budget.buffered_json_max_bytes,
            source_scale,
        )
        .max(ceiling.p0_min_http_body_bytes),
        stream_chunk_max_bytes: scale_usize(
            ceiling.llm_gateway_budget.stream_chunk_max_bytes,
            source_scale,
        )
        .max(ceiling.p0_min_http_body_bytes),
        stream_event_max_bytes: scale_usize(
            ceiling.llm_gateway_budget.stream_event_max_bytes,
            source_scale,
        )
        .max(ceiling.p0_min_http_body_bytes),
        stream_max_events: scale_usize(ceiling.llm_gateway_budget.stream_max_events, source_scale)
            .max(1),
        response_body_max_bytes: scale_usize(
            ceiling.llm_gateway_budget.response_body_max_bytes,
            source_scale,
        )
        .max(ceiling.p0_min_http_body_bytes),
    };
    let transcript_governance_budget = profile_ceilings::compile_transcript_governance_budget(
        ceiling.transcript_governance_budget,
        source_scale,
        store_budget,
        adapter_budget,
    );
    let visual_perception_budget = profile_ceilings::compile_visual_perception_budget(
        ceiling.visual_perception_budget,
        source_scale,
        store_budget,
    );
    let store_working_set = ceiling.store_working_set.scaled(source_scale);
    let evidence_document_budget = compile_evidence_document_budget(
        memory_core_budget,
        runtime_job_budget,
        store_budget,
        store_working_set,
    );
    let mut report = Box::new(RuntimeBudgetReport {
        report_id: String::new(),
        profile: input.profile,
        deployment_target: input.profile.target(),
        deployment_role: input.profile.role(),
        store_medium: input.static_platform_manifest.store_medium,
        store_working_set,
        volatile_memory_headroom: VolatileMemoryHeadroom::from_snapshot(
            &input.static_platform_manifest,
            &input.resource_snapshot,
        ),
        embedded_write_headroom: EmbeddedWriteHeadroom::from_snapshot(
            input.static_platform_manifest.store_medium,
            &input.resource_snapshot,
        ),
        filesystem_headroom: FilesystemHeadroom::from_snapshot(
            input.static_platform_manifest.store_medium,
            &input.resource_snapshot,
        ),
        resource_snapshot: input.resource_snapshot,
        static_platform_manifest: input.static_platform_manifest,
        provider_model_context_limit: input.provider_model_context_limit,
        memory_core_budget,
        graph_expansion_budget,
        facet_recall_budget,
        recall_delivery_budget,
        governed_state_budget,
        evidence_document_budget,
        store_budget,
        adapter_budget,
        projection_source_budget,
        projection_render_budget,
        maintenance_budget,
        runtime_job_budget,
        llm_gateway_budget,
        transcript_governance_budget,
        visual_perception_budget,
        limited_by,
        unavailable_reasons,
    });
    finalize_runtime_budget_report_id_in_place(&mut report);
    report
}

pub fn compile_runtime_budget(input: RuntimeBudgetInput) -> RuntimeBudgetReport {
    *compile_runtime_budget_inner_boxed(Box::new(input))
}

#[inline(never)]
fn compile_runtime_budget_boxed(
    profile: ProfileId,
    static_platform_manifest: &StaticPlatformManifest,
    provider_model_context_limit: Option<&ProviderModelContextLimit>,
    resource_snapshot: RuntimeResourceSnapshot,
) -> Box<RuntimeBudgetReport> {
    let input = Box::new(RuntimeBudgetInput {
        profile,
        resource_snapshot,
        static_platform_manifest: static_platform_manifest.clone(),
        provider_model_context_limit: provider_model_context_limit.cloned(),
    });
    compile_runtime_budget_inner_boxed(input)
}

#[inline(never)]
fn compile_authority_report(
    profile: ProfileId,
    static_platform_manifest: &StaticPlatformManifest,
    provider_model_context_limit: Option<&ProviderModelContextLimit>,
    compile_mode: &RuntimeBudgetCompileMode,
    resource_snapshot: RuntimeResourceSnapshot,
    admission_store_ceiling: Option<StoreRuntimeBudget>,
) -> Box<RuntimeBudgetReport> {
    let mut report = compile_runtime_budget_boxed(
        profile,
        static_platform_manifest,
        provider_model_context_limit,
        resource_snapshot,
    );
    match compile_mode {
        RuntimeBudgetCompileMode::Production => {}
        #[cfg(feature = "nonproduction-replay-harness")]
        RuntimeBudgetCompileMode::Nonproduction(limits) => {
            *report = apply_nonproduction_runtime_budget_limits(*report, limits);
        }
    }
    if let Some(ceiling) = admission_store_ceiling {
        apply_store_budget_ceiling_in_place(
            &mut report,
            ceiling,
            "runtime_store_admission_ceiling",
        );
    }
    report
}

fn validate_authority_configuration(
    profile: ProfileId,
    manifest: &StaticPlatformManifest,
    probe_registration: &RuntimeResourceProbeRegistration,
) -> Result<()> {
    if manifest.profile != profile {
        return Err(Error::config(
            "runtime_budget_authority_config",
            "manifest_profile_mismatch",
        ));
    }
    if manifest.deployment_target != profile.target() {
        return Err(Error::config(
            "runtime_budget_authority_config",
            "manifest_deployment_target_mismatch",
        ));
    }
    if manifest.deployment_role != profile.role() {
        return Err(Error::config(
            "runtime_budget_authority_config",
            "manifest_deployment_role_mismatch",
        ));
    }
    if profile.role() == RoleFeature::DevFull && !cfg!(feature = "nonproduction-replay-harness") {
        return Err(Error::config(
            "runtime_budget_authority_config",
            "dev_full_requires_nonproduction_replay_harness",
        ));
    }

    let source = probe_registration.attested_source();
    if !target_accepts_source(profile.target(), source) {
        return Err(Error::config(
            "runtime_budget_authority_config",
            format!(
                "deployment_target_source_mismatch:target={}:source={}",
                profile.target().as_str(),
                source.as_str()
            ),
        ));
    }

    match (
        source,
        probe_registration.host_storage_observation(),
        manifest.store_medium,
    ) {
        (
            RuntimeResourceProbeSource::FirmwareManifest,
            None,
            RuntimeStoreMedium::VolatileMemory | RuntimeStoreMedium::EmbeddedFlash,
        )
        | (
            RuntimeResourceProbeSource::HostMacos
            | RuntimeResourceProbeSource::HostLinux
            | RuntimeResourceProbeSource::HostWindows
            | RuntimeResourceProbeSource::HostOther,
            Some(HostStorageObservation::VolatileMemory),
            RuntimeStoreMedium::VolatileMemory,
        )
        | (
            RuntimeResourceProbeSource::HostMacos
            | RuntimeResourceProbeSource::HostLinux
            | RuntimeResourceProbeSource::HostWindows
            | RuntimeResourceProbeSource::HostOther,
            Some(HostStorageObservation::PersistentFilesystem),
            RuntimeStoreMedium::PersistentFilesystem,
        ) => Ok(()),
        _ => Err(Error::config(
            "runtime_budget_authority_config",
            "store_medium_probe_registration_mismatch",
        )),
    }
}

fn validate_authority_snapshot(
    profile: ProfileId,
    attested_source: RuntimeResourceProbeSource,
    store_medium: RuntimeStoreMedium,
    snapshot: &RuntimeResourceSnapshot,
    now_secs: u64,
) -> Result<()> {
    if snapshot.ttl_ms == 0 {
        return Err(Error::config(
            "runtime_budget_resource_snapshot",
            "snapshot_ttl_must_be_nonzero",
        ));
    }
    if snapshot.observed_at_unix_secs > now_secs {
        return Err(Error::config(
            "runtime_budget_resource_snapshot",
            "snapshot_observed_at_is_in_the_future",
        ));
    }
    if snapshot.stale || snapshot.is_expired(now_secs) {
        return Err(Error::config(
            "runtime_budget_resource_snapshot",
            "probe_returned_stale_snapshot",
        ));
    }
    if snapshot.source != attested_source {
        return Err(Error::config(
            "runtime_budget_resource_source",
            format!(
                "snapshot_source_mismatch:expected={}:actual={}",
                attested_source.as_str(),
                snapshot.source.as_str()
            ),
        ));
    }
    if profile.target() == TargetFeature::Esp {
        validate_esp_resource_snapshot(snapshot, store_medium)
    } else {
        validate_host_resource_snapshot(snapshot, store_medium)
    }
}

const fn target_accepts_source(target: TargetFeature, source: RuntimeResourceProbeSource) -> bool {
    matches!(
        (target, source),
        (
            TargetFeature::Esp,
            RuntimeResourceProbeSource::FirmwareManifest
        ) | (
            TargetFeature::LinuxDevice,
            RuntimeResourceProbeSource::HostLinux
        ) | (
            TargetFeature::DesktopMacos,
            RuntimeResourceProbeSource::HostMacos
        ) | (
            TargetFeature::DesktopLinux,
            RuntimeResourceProbeSource::HostLinux
        ) | (
            TargetFeature::DesktopWindows,
            RuntimeResourceProbeSource::HostWindows
        ) | (
            TargetFeature::ServerLinux,
            RuntimeResourceProbeSource::HostLinux
        )
    )
}

fn validate_esp_resource_snapshot(
    snapshot: &RuntimeResourceSnapshot,
    store_medium: RuntimeStoreMedium,
) -> Result<()> {
    if snapshot.memory_total_bytes.is_some() || snapshot.memory_available_bytes.is_some() {
        return Err(resource_snapshot_error("esp_snapshot_contains_host_memory"));
    }
    if snapshot.unavailable_reason.is_some() && snapshot.available_parallelism.is_some() {
        return Err(resource_snapshot_error(
            "esp_unavailable_snapshot_contains_cpu_fact",
        ));
    }

    let heap = (
        snapshot.internal_heap_free_bytes,
        snapshot.internal_heap_minimum_free_bytes,
        snapshot.internal_heap_largest_block_bytes,
    );
    if snapshot.unavailable_reason.is_none()
        || heap.0.is_some()
        || heap.1.is_some()
        || heap.2.is_some()
    {
        let (Some(free), Some(minimum_free), Some(largest_block)) = heap else {
            return Err(resource_snapshot_error(
                "esp_internal_heap_facts_incomplete",
            ));
        };
        if minimum_free > free || largest_block > free {
            return Err(resource_snapshot_error(
                "esp_internal_heap_relationship_invalid",
            ));
        }
    }

    let psram = (
        snapshot.psram_total_bytes,
        snapshot.psram_free_bytes,
        snapshot.psram_largest_block_bytes,
    );
    if psram.0.is_some() || psram.1.is_some() || psram.2.is_some() {
        let (Some(total), Some(free), Some(largest_block)) = psram else {
            return Err(resource_snapshot_error("esp_psram_facts_incomplete"));
        };
        if free > total || largest_block > free {
            return Err(resource_snapshot_error("esp_psram_relationship_invalid"));
        }
    }

    let storage = (
        snapshot.storage_total_bytes,
        snapshot.storage_available_bytes,
    );
    if (store_medium == RuntimeStoreMedium::EmbeddedFlash && snapshot.unavailable_reason.is_none())
        || storage.0.is_some()
        || storage.1.is_some()
    {
        let (Some(total), Some(available)) = storage else {
            return Err(resource_snapshot_error("esp_storage_facts_incomplete"));
        };
        if available > total {
            return Err(resource_snapshot_error("esp_storage_relationship_invalid"));
        }
    }
    Ok(())
}

fn validate_host_resource_snapshot(
    snapshot: &RuntimeResourceSnapshot,
    store_medium: RuntimeStoreMedium,
) -> Result<()> {
    if snapshot.internal_heap_free_bytes.is_some()
        || snapshot.internal_heap_minimum_free_bytes.is_some()
        || snapshot.internal_heap_largest_block_bytes.is_some()
        || snapshot.psram_total_bytes.is_some()
        || snapshot.psram_free_bytes.is_some()
        || snapshot.psram_largest_block_bytes.is_some()
    {
        return Err(resource_snapshot_error(
            "host_snapshot_contains_firmware_memory",
        ));
    }
    if let (Some(total), Some(available)) =
        (snapshot.memory_total_bytes, snapshot.memory_available_bytes)
    {
        if available > total {
            return Err(resource_snapshot_error("host_memory_relationship_invalid"));
        }
    }
    let storage = (
        snapshot.storage_total_bytes,
        snapshot.storage_available_bytes,
    );
    if store_medium == RuntimeStoreMedium::PersistentFilesystem
        && (snapshot.unavailable_reason.is_none() || storage.0.is_some() || storage.1.is_some())
    {
        let (Some(total), Some(available)) = storage else {
            return Err(resource_snapshot_error("host_storage_facts_incomplete"));
        };
        if available > total {
            return Err(resource_snapshot_error("host_storage_relationship_invalid"));
        }
    }
    Ok(())
}

fn resource_snapshot_error(message: &'static str) -> Error {
    Error::config("runtime_budget_resource_snapshot", message)
}

fn default_probe_registration(
    profile: ProfileId,
    manifest: &StaticPlatformManifest,
) -> Result<RuntimeResourceProbeRegistration> {
    if profile.target() == TargetFeature::Esp {
        return Ok(RuntimeResourceProbeRegistration::firmware_unavailable());
    }
    match manifest.store_medium {
        RuntimeStoreMedium::VolatileMemory => Ok(RuntimeResourceProbeRegistration::host(
            HostRuntimeResourceProbe::for_volatile_memory(),
        )),
        RuntimeStoreMedium::PersistentFilesystem => Err(Error::config(
            "runtime_budget_authority_config",
            "persistent_filesystem_requires_path_bound_host_probe",
        )),
        RuntimeStoreMedium::EmbeddedFlash => Err(Error::config(
            "runtime_budget_authority_config",
            "host_profile_cannot_use_embedded_flash",
        )),
    }
}

#[cfg(feature = "nonproduction-replay-harness")]
fn host_storage_observation_for_medium(
    store_medium: RuntimeStoreMedium,
) -> Result<HostStorageObservation> {
    match store_medium {
        RuntimeStoreMedium::VolatileMemory => Ok(HostStorageObservation::VolatileMemory),
        RuntimeStoreMedium::PersistentFilesystem => {
            Ok(HostStorageObservation::PersistentFilesystem)
        }
        RuntimeStoreMedium::EmbeddedFlash => Err(Error::config(
            "runtime_budget_authority_config",
            "host_profile_cannot_use_embedded_flash",
        )),
    }
}

#[inline(never)]
fn apply_store_budget_ceiling_in_place(
    report: &mut RuntimeBudgetReport,
    ceiling: StoreRuntimeBudget,
    limited_by: &'static str,
) {
    let constrained = min_store_budget(report.store_budget, ceiling);
    if constrained != report.store_budget {
        report.store_budget = constrained;
        report.limited_by.push(limited_by.to_string());
        recompile_store_derived_budgets(report);
        report.limited_by.compact_sort();
        report.limited_by.dedup();
        finalize_runtime_budget_report_id_in_place(report);
    }
}

#[cfg(feature = "nonproduction-replay-harness")]
fn apply_store_budget_ceiling(
    mut report: RuntimeBudgetReport,
    ceiling: StoreRuntimeBudget,
    limited_by: &'static str,
) -> RuntimeBudgetReport {
    apply_store_budget_ceiling_in_place(&mut report, ceiling, limited_by);
    report
}

fn recompile_store_derived_budgets(report: &mut RuntimeBudgetReport) {
    report.evidence_document_budget = compile_evidence_document_budget(
        report.memory_core_budget,
        report.runtime_job_budget,
        report.store_budget,
        report.store_working_set,
    );
    report.transcript_governance_budget = profile_ceilings::clamp_transcript_governance_budget(
        report.transcript_governance_budget,
        report.store_budget,
        report.adapter_budget,
    );
    report.visual_perception_budget = profile_ceilings::clamp_visual_perception_budget(
        report.visual_perception_budget,
        report.store_budget,
    );
}

fn min_store_budget(left: StoreRuntimeBudget, right: StoreRuntimeBudget) -> StoreRuntimeBudget {
    StoreRuntimeBudget {
        metric_source_max_items: left
            .metric_source_max_items
            .min(right.metric_source_max_items),
        event_log_max_items: left.event_log_max_items.min(right.event_log_max_items),
        kv_max_entries: left.kv_max_entries.min(right.kv_max_entries),
        blob_max_bytes: left.blob_max_bytes.min(right.blob_max_bytes),
        snapshot_max_bytes: left.snapshot_max_bytes.min(right.snapshot_max_bytes),
        logical_namespace_max_bytes: left
            .logical_namespace_max_bytes
            .min(right.logical_namespace_max_bytes),
        logical_key_max_bytes: left.logical_key_max_bytes.min(right.logical_key_max_bytes),
        event_record_key_max_bytes: left
            .event_record_key_max_bytes
            .min(right.event_record_key_max_bytes),
        export_max_bytes: left.export_max_bytes.min(right.export_max_bytes),
        import_max_bytes: left.import_max_bytes.min(right.import_max_bytes),
    }
}

#[cfg(feature = "nonproduction-replay-harness")]
pub fn compile_nonproduction_runtime_budget(
    input: RuntimeBudgetInput,
    limits: NonproductionRuntimeBudgetLimits,
) -> Result<RuntimeBudgetReport> {
    limits.validate()?;
    Ok(apply_nonproduction_runtime_budget_limits(
        compile_runtime_budget(input),
        &limits,
    ))
}

#[cfg(feature = "nonproduction-replay-harness")]
fn apply_nonproduction_runtime_budget_limits(
    mut report: RuntimeBudgetReport,
    limits: &NonproductionRuntimeBudgetLimits,
) -> RuntimeBudgetReport {
    if let Some(ceiling) = limits.graph_expansion_budget {
        let constrained = min_graph_expansion_budget(report.graph_expansion_budget, ceiling);
        if constrained != report.graph_expansion_budget {
            report.graph_expansion_budget = constrained;
            report
                .limited_by
                .push("nonproduction_graph_expansion_limit".to_string());
        }
    }
    if let Some(ceiling) = limits.facet_recall_budget {
        let constrained = min_facet_recall_budget(report.facet_recall_budget, ceiling);
        if constrained != report.facet_recall_budget {
            report.facet_recall_budget = constrained;
            report
                .limited_by
                .push("nonproduction_facet_recall_limit".to_string());
        }
    }
    if let Some(ceiling) = limits.recall_delivery_budget {
        let constrained = min_recall_delivery_budget(report.recall_delivery_budget, ceiling);
        if constrained != report.recall_delivery_budget {
            report.recall_delivery_budget = constrained;
            report
                .limited_by
                .push("nonproduction_recall_delivery_limit".to_string());
        }
    }
    if let Some(ceiling) = limits.transcript_governance_budget {
        let constrained =
            min_transcript_governance_budget(report.transcript_governance_budget, ceiling);
        if constrained != report.transcript_governance_budget {
            report.transcript_governance_budget = constrained;
            report
                .limited_by
                .push("nonproduction_transcript_governance_limit".to_string());
        }
    }
    if let Some(ceiling) = limits.store_budget_limit {
        report.store_working_set.max_transaction_addresses = report
            .store_working_set
            .max_transaction_addresses
            .min(ceiling.kv_max_entries);
        report.store_working_set.max_transaction_events = report
            .store_working_set
            .max_transaction_events
            .min(ceiling.event_log_max_items);
        let constrained = min_store_budget(report.store_budget, ceiling);
        if constrained != report.store_budget {
            report.store_budget = constrained;
            report
                .limited_by
                .push("nonproduction_store_budget_limit".to_string());
        }
    }
    recompile_store_derived_budgets(&mut report);
    report.limited_by.compact_sort();
    report.limited_by.dedup();
    finalize_runtime_budget_report_id(report)
}

#[cfg(feature = "nonproduction-replay-harness")]
fn min_graph_expansion_budget(
    compiled: GraphExpansionRuntimeBudget,
    ceiling: GraphExpansionRuntimeBudget,
) -> GraphExpansionRuntimeBudget {
    GraphExpansionRuntimeBudget {
        max_hops: compiled.max_hops.min(ceiling.max_hops),
        max_seed_candidates: compiled
            .max_seed_candidates
            .min(ceiling.max_seed_candidates),
        max_expanded_candidates: compiled
            .max_expanded_candidates
            .min(ceiling.max_expanded_candidates),
        max_neighbors_per_candidate: compiled
            .max_neighbors_per_candidate
            .min(ceiling.max_neighbors_per_candidate),
        max_graph_nodes_loaded: compiled
            .max_graph_nodes_loaded
            .min(ceiling.max_graph_nodes_loaded),
        max_graph_edges_loaded: compiled
            .max_graph_edges_loaded
            .min(ceiling.max_graph_edges_loaded),
        max_backlinks_loaded: compiled
            .max_backlinks_loaded
            .min(ceiling.max_backlinks_loaded),
        compact_graph_node_limit: compiled
            .compact_graph_node_limit
            .min(ceiling.compact_graph_node_limit),
        compact_graph_edge_limit: compiled
            .compact_graph_edge_limit
            .min(ceiling.compact_graph_edge_limit),
        default_recall_multi_hop_allowed: compiled.default_recall_multi_hop_allowed
            && ceiling.default_recall_multi_hop_allowed,
        eval_recall_multi_hop_allowed: compiled.eval_recall_multi_hop_allowed
            && ceiling.eval_recall_multi_hop_allowed,
    }
}

#[cfg(feature = "nonproduction-replay-harness")]
fn min_facet_recall_budget(
    compiled: FacetRecallRuntimeBudget,
    ceiling: FacetRecallRuntimeBudget,
) -> FacetRecallRuntimeBudget {
    FacetRecallRuntimeBudget {
        max_query_facets: compiled.max_query_facets.min(ceiling.max_query_facets),
        max_facet_index_docs_read: compiled
            .max_facet_index_docs_read
            .min(ceiling.max_facet_index_docs_read),
        max_facet_anchor_candidates: compiled
            .max_facet_anchor_candidates
            .min(ceiling.max_facet_anchor_candidates),
        max_facet_expanded_candidates: compiled
            .max_facet_expanded_candidates
            .min(ceiling.max_facet_expanded_candidates),
    }
}

#[cfg(feature = "nonproduction-replay-harness")]
fn min_recall_delivery_budget(
    compiled: RecallDeliveryRuntimeBudget,
    ceiling: RecallDeliveryRuntimeBudget,
) -> RecallDeliveryRuntimeBudget {
    RecallDeliveryRuntimeBudget {
        max_selected_candidates: compiled
            .max_selected_candidates
            .min(ceiling.max_selected_candidates),
        max_rendered_capsules: compiled
            .max_rendered_capsules
            .min(ceiling.max_rendered_capsules),
        max_capsule_chars: compiled.max_capsule_chars.min(ceiling.max_capsule_chars),
        max_loss_ledger_entries: compiled
            .max_loss_ledger_entries
            .min(ceiling.max_loss_ledger_entries),
    }
}

#[cfg(feature = "nonproduction-replay-harness")]
fn min_transcript_governance_budget(
    compiled: TranscriptGovernanceBudget,
    ceiling: TranscriptGovernanceBudget,
) -> TranscriptGovernanceBudget {
    profile_ceilings::min_transcript_governance_budget(compiled, ceiling)
}

#[cfg(feature = "nonproduction-replay-harness")]
fn validate_graph_expansion_budget(budget: GraphExpansionRuntimeBudget) -> Result<()> {
    if budget.max_hops == 0
        || budget.max_hops > 2
        || budget.max_seed_candidates == 0
        || budget.max_expanded_candidates == 0
        || budget.max_neighbors_per_candidate == 0
        || budget.max_graph_nodes_loaded == 0
        || budget.max_graph_edges_loaded == 0
        || budget.max_backlinks_loaded == 0
        || budget.compact_graph_node_limit == 0
        || budget.compact_graph_edge_limit == 0
    {
        return Err(nonproduction_limits_error(
            "graph_expansion_budget_has_zero_or_out_of_range_field",
        ));
    }
    if budget.max_hops == 1
        && (budget.default_recall_multi_hop_allowed || budget.eval_recall_multi_hop_allowed)
    {
        return Err(nonproduction_limits_error(
            "graph_expansion_multi_hop_requires_two_hops",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests;

mod profile_ceilings;
#[allow(unused_imports)]
use self::profile_ceilings::compile_evidence_document_budget;
#[allow(unused_imports)]
use self::profile_ceilings::finalize_runtime_budget_report_id;
#[allow(unused_imports)]
use self::profile_ceilings::finalize_runtime_budget_report_id_in_place;
#[allow(unused_imports)]
use self::profile_ceilings::max_usize;
#[allow(unused_imports)]
use self::profile_ceilings::memory_scale;
#[cfg(feature = "nonproduction-replay-harness")]
#[allow(unused_imports)]
use self::profile_ceilings::nonproduction_limits_error;
#[allow(unused_imports)]
use self::profile_ceilings::pressure_scale;
#[allow(unused_imports)]
use self::profile_ceilings::profile_budget;
#[allow(unused_imports)]
use self::profile_ceilings::profile_budget_ceiling;
#[allow(unused_imports)]
use self::profile_ceilings::scale_usize;
#[allow(unused_imports)]
use self::profile_ceilings::storage_scale;
#[cfg(feature = "nonproduction-replay-harness")]
#[allow(unused_imports)]
use self::profile_ceilings::store_budget_is_at_least;
#[cfg(feature = "nonproduction-replay-harness")]
#[allow(unused_imports)]
use self::profile_ceilings::validate_facet_recall_budget;
#[cfg(feature = "nonproduction-replay-harness")]
#[allow(unused_imports)]
use self::profile_ceilings::validate_recall_delivery_budget;
#[cfg(feature = "nonproduction-replay-harness")]
#[allow(unused_imports)]
use self::profile_ceilings::validate_store_budget;
#[cfg(feature = "nonproduction-replay-harness")]
#[allow(unused_imports)]
use self::profile_ceilings::validate_transcript_governance_budget;
#[allow(unused_imports)]
use self::profile_ceilings::ProfileBudgetCeiling;
#[allow(unused_imports)]
use self::profile_ceilings::ProfileBudgetSpec;
#[allow(unused_imports)]
use self::profile_ceilings::MB;
