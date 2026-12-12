#![cfg_attr(feature = "target-esp", allow(dead_code))]
use super::*;

#[derive(Clone, Debug)]
pub struct MemoryProjectionRequest {
    pub binding: bm_core::memory::ProceduralProjectionBindingV1,
    pub temporal_operation: MemoryRecallTemporalOperation,
    pub user_query: String,
    pub system_max_len: usize,
    pub recent_messages_limit: usize,
    pub pressure: crate::PressureLevel,
    pub mode_input: RuntimeLifecycleModeInput,
    pub structured_query_facets: Vec<QueryFacetInput>,
    pub tool_registry_refs: Vec<AgentToolRegistryRef>,
}

#[derive(Clone, Debug)]
pub struct MemoryBriefProjectionRequest {
    pub binding: bm_core::memory::ProceduralProjectionBindingV1,
    pub temporal_operation: MemoryRecallTemporalOperation,
    pub user_query: String,
    pub system_max_len: usize,
    pub max_episodic_pulses: u8,
    pub max_factual_items: u8,
    pub include_procedural_hints: bool,
    pub pressure: crate::PressureLevel,
    pub mode_input: RuntimeLifecycleModeInput,
    pub structured_query_facets: Vec<QueryFacetInput>,
    pub tool_registry_refs: Vec<AgentToolRegistryRef>,
}

/// Composable optional inputs for `project_with_options`, `project_brief_with_options`,
/// and `project_safe_with_options`.
#[derive(Clone, Debug, Default)]
pub struct MemoryProjectionOptions<'a> {
    pub perception_host: Option<&'a crate::PerceptionHostHandle>,
    /// Explicit suppression takes precedence over any selector.
    pub omit_subject_soul: bool,
    pub subject_soul_selector: Option<bm_core::memory::SubjectSoulReadSelectorV1>,
    pub external_grounded_snippets: &'a [bm_core::memory::ExternalGroundedSnippetV1],
}

impl<'a> MemoryProjectionOptions<'a> {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn perception_host(mut self, host: &'a crate::PerceptionHostHandle) -> Self {
        self.perception_host = Some(host);
        self
    }

    pub fn subject_soul_selector(
        mut self,
        selector: Option<bm_core::memory::SubjectSoulReadSelectorV1>,
    ) -> Self {
        self.omit_subject_soul = false;
        self.subject_soul_selector = selector;
        self
    }

    /// Omit Soul material and the turn's Soul admission, preserving ordinary recall.
    pub fn without_subject_soul(mut self) -> Self {
        self.subject_soul_selector = None;
        self.omit_subject_soul = true;
        self
    }

    pub(crate) fn resolved_soul_selector(
        &self,
        temporal: MemoryRecallTemporalOperation,
    ) -> crate::Result<Option<bm_core::memory::SubjectSoulReadSelectorV1>> {
        use bm_core::memory::SubjectSoulReadSelectorV1 as Selector;
        if self.omit_subject_soul {
            return Ok(None);
        }
        match (temporal, self.subject_soul_selector.as_ref()) {
            (MemoryRecallTemporalOperation::Current, None) => Ok(Some(Selector::Current)),
            (MemoryRecallTemporalOperation::HistoricalAsOf { .. }, Some(Selector::Current)) => {
                Err(crate::Error::invalid_input(
                    "subject_soul_projection_selector",
                    "historical projection requires an exact Subject Soul selector",
                ))
            }
            (_, selector) => Ok(selector.cloned()),
        }
    }

    pub fn external_snippets(
        mut self,
        snippets: &'a [bm_core::memory::ExternalGroundedSnippetV1],
    ) -> Self {
        self.external_grounded_snippets = snippets;
        self
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LLMRuntimeProjectionEnvelope {
    /// Trusted per-operation presentation clock; never persisted as memory truth.
    pub user_local_time: Option<bm_core::memory::UserLocalTimeContext>,
    pub projection_id: String,
    pub runtime_awareness: String,
    pub subject_mount: SoulLifeProjectionReport,
    /// Model-runtime guidance only. Safe UI/operator surfaces exclude its content.
    pub expression_guidance: Option<bm_core::memory::SubjectExpressionDiscipline>,
    pub boundary_protocol: RuntimeDisclosureProtocolReport,
    pub protected_private_runtime_context: Vec<RuntimeProjectionSourceBlock>,
    pub governed_memory_evidence: Vec<RuntimeProjectionSourceBlock>,
    pub procedural_evidence: Vec<RuntimeProjectionSourceBlock>,
    pub external_knowledge_evidence: Vec<RuntimeProjectionSourceBlock>,
    pub agent_skill_hints: Vec<ProjectedAgentSkillHint>,
    pub agent_tool_hints: Vec<AgentToolHint>,
    pub runtime_constraints: Vec<RuntimeProjectionSourceBlock>,
    pub work_integrity: WorkIntegrityReport,
    pub operator_audit_excluded_source_ids: Vec<String>,
    pub section_names: Vec<String>,
    pub rendered_block: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemoryProjectionSurfaceSet {
    pub prompt: String,
    pub ui_api: String,
    pub operator_raw: String,
    pub gateway_raw_audit: String,
    pub shared_fact_surface: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PrivateDisclosureSurfaceReport {
    pub surface: String,
    pub protected_exact_echo_count: u32,
    pub forbidden_marker_count: u32,
    pub violation_count: u32,
    pub passed: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SoulLifeProjectionReport {
    pub identity_mount: String,
    pub relationship_position: String,
    pub situated_now: String,
    pub current_reasoning_basis: String,
    pub reply_stance: String,
    pub initiative_posture: String,
    pub boundary_mode: String,
    pub degraded_reason: Option<String>,
    pub evidence_refs: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RuntimeDisclosureProtocolReport {
    pub runtime_private_context_allowed: bool,
    pub foreground_disclosure_allowed: bool,
    pub protected_sources: Vec<String>,
    pub disclosure_rule: String,
    pub final_llm_privacy_judge_allowed: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RuntimeProjectionSourceBlock {
    pub owner_ref: Option<GovernedMemoryOwnerRef>,
    pub source_id: String,
    pub role: String,
    pub content: String,
    pub evidence_refs: Vec<String>,
    pub protected: bool,
    pub shared_fact_surface_allowed: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemoryProjectionDeliveryDigestContentEntry {
    pub owner_ref: GovernedMemoryOwnerRef,
    pub candidate_id: String,
    pub content_sha256: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemoryProjectionDeliveryDigestEntry {
    pub owner_ref: GovernedMemoryOwnerRef,
    pub candidate_id: String,
    pub source_block_sha256: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct MemoryProjectionProceduralDigestContentEntry {
    pub candidate_ref: String,
    pub content_sha256: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct MemoryProjectionProceduralDigestReceipt {
    pub candidate_ref: String,
    pub source_block_sha256: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemoryProjectionDeliveryDigestManifest {
    pub schema_version: u32,
    pub system_memory_block_sha256: String,
    pub capsule_entries: Vec<MemoryProjectionDeliveryDigestContentEntry>,
    pub governed_block_entries: Vec<MemoryProjectionDeliveryDigestContentEntry>,
    pub prompt_visible_entries: Vec<MemoryProjectionDeliveryDigestContentEntry>,
    pub deterministic_envelope_sha256: String,
    pub exact_render_match: bool,
    pub candidate_receipts: Vec<MemoryProjectionDeliveryDigestEntry>,
    pub(crate) procedural_block_entries: Vec<MemoryProjectionProceduralDigestContentEntry>,
    pub(crate) procedural_prompt_visible_entries: Vec<MemoryProjectionProceduralDigestContentEntry>,
    pub(crate) procedural_candidate_receipts: Vec<MemoryProjectionProceduralDigestReceipt>,
    pub integrity_failures: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkIntegrityReport {
    pub task_goal: String,
    pub evidence_ceiling: String,
    pub tool_permission_boundary: String,
    pub uncertainty_rule: String,
    pub no_obstruction_rule: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PrivateDisclosureIntegrityReport {
    pub checked_surfaces: Vec<String>,
    pub surface_reports: Vec<PrivateDisclosureSurfaceReport>,
    pub blocked_source_ids: Vec<String>,
    pub redacted_source_ids: Vec<String>,
    pub raw_private_violation_count: u32,
    pub passed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryProjectionSafeAuditReport {
    pub projection_id: String,
    pub source_budget_chars: usize,
    pub render_budget_chars: usize,
    pub injected: bool,
    pub truncated: bool,
    pub runtime_private_context_allowed: bool,
    pub foreground_disclosure_allowed: bool,
    pub private_gate_reason: String,
    pub evidence_ref_count: usize,
    pub budget_decision_count: usize,
    pub privacy_decision_count: usize,
    pub dropped_candidate_count: usize,
    pub faithfulness_passed: bool,
    pub unsupported_claim_count: usize,
    pub disclosure_integrity_passed: bool,
    pub raw_private_violation_count: u32,
    pub graph_used: bool,
    pub graph_maintenance_required: bool,
    pub graph_read_path_mutation_delta: usize,
    pub delivery_digest_verified: bool,
    pub delivery_digest_candidate_count: usize,
    pub agent_skill_selected_count: usize,
    pub agent_tool_selected_count: usize,
    pub agent_tool_cold_start_selection_used: bool,
    pub agent_tool_rejection_count: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryProjectionGatewayAuditView {
    pub projection_id: String,
    pub provider_projection_chars: usize,
    pub block: String,
    pub redacted: bool,
    pub redacted_source_count: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryRecallDeliverySafeView {
    pub selected_count: usize,
    pub rendered_count: usize,
    pub redacted_candidate_count: usize,
    pub rendered_chars: usize,
    pub render_growth: usize,
    pub integrity_failures: Vec<String>,
    pub delivery_drop_reasons: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct ProviderProjectionPayload {
    pub(crate) system_memory_block: String,
    pub(crate) recent_messages: Vec<SessionMessage>,
    pub(crate) agent_tool_hints: Vec<AgentToolHint>,
    pub(crate) visual_delivery: Option<crate::ProviderVisualDeliveryPacket>,
}

impl ProviderProjectionPayload {
    pub fn system_memory_block(&self) -> &str {
        &self.system_memory_block
    }

    pub fn recent_messages(&self) -> &[SessionMessage] {
        &self.recent_messages
    }

    pub fn agent_tool_hints(&self) -> &[AgentToolHint] {
        &self.agent_tool_hints
    }

    /// Real media parts prepared for this turn. The host must return an exact
    /// API-boundary receipt before any reply derived from them is learnable.
    pub fn visual_delivery(&self) -> Option<&crate::ProviderVisualDeliveryPacket> {
        self.visual_delivery.as_ref()
    }
}

/// Public projection evidence intentionally excludes provider/private material.
///
/// ```compile_fail
/// fn provider_prompt_is_not_public(report: &bm_sdk::MemoryProjectionReport) {
///     let _ = report.system_memory_block();
/// }
/// ```
///
/// ```compile_fail
/// fn raw_context_is_not_public(report: &bm_sdk::MemoryProjectionReport) {
///     let _ = report.context;
/// }
/// ```
///
/// ```compile_fail
/// fn runtime_envelope_is_not_public(report: &bm_sdk::MemoryProjectionReport) {
///     let _ = report.runtime_projection;
/// }
/// ```
///
/// ```compile_fail
/// fn digest_manifest_is_not_public(report: &bm_sdk::MemoryProjectionReport) {
///     let _ = report.delivery_digest_manifest;
/// }
/// ```
pub struct MemoryProjectionReport {
    pub(crate) selection_receipt: Option<bm_core::memory::MemoryTurnProjectionReceiptV2>,
    pub(crate) temporal_operation: MemoryRecallTemporalOperation,
    pub(crate) ui_api_projection: String,
    pub(crate) ui_api_chars: usize,
    pub(crate) operator_projection: String,
    pub(crate) shared_fact_projection: String,
    pub(crate) agent_tool_hints: Vec<AgentToolHint>,
    pub(crate) audit: MemoryProjectionSafeAuditReport,
    pub(crate) gateway_audit: MemoryProjectionGatewayAuditView,
    pub(crate) procedural_delivery_reports: Vec<ProceduralMemoryDeliveryView>,
    pub(crate) recall_delivery: MemoryRecallDeliverySafeView,
    pub(crate) lifecycle_report: RuntimeLifecycleReport,
    pub(crate) governed_public_report: crate::GovernedRecallPublicReportV1,
    pub(crate) governed_operator_report: crate::GovernedRecallOperatorReportV1,
}

impl MemoryProjectionReport {
    pub fn selection_receipt(&self) -> Option<&bm_core::memory::MemoryTurnProjectionReceiptV2> {
        self.selection_receipt.as_ref()
    }

    pub const fn temporal_operation(&self) -> MemoryRecallTemporalOperation {
        self.temporal_operation
    }

    pub fn ui_api_projection(&self) -> &str {
        &self.ui_api_projection
    }

    pub const fn ui_api_chars(&self) -> usize {
        self.ui_api_chars
    }

    pub fn operator_projection(&self) -> &str {
        &self.operator_projection
    }

    pub fn shared_fact_projection(&self) -> &str {
        &self.shared_fact_projection
    }

    pub fn agent_tool_hints(&self) -> &[AgentToolHint] {
        &self.agent_tool_hints
    }

    pub fn audit(&self) -> &MemoryProjectionSafeAuditReport {
        &self.audit
    }

    pub fn gateway_audit(&self) -> &MemoryProjectionGatewayAuditView {
        &self.gateway_audit
    }

    pub fn procedural_delivery_reports(&self) -> &[ProceduralMemoryDeliveryView] {
        &self.procedural_delivery_reports
    }

    pub fn recall_delivery(&self) -> &MemoryRecallDeliverySafeView {
        &self.recall_delivery
    }

    pub fn governed_public_report(&self) -> &crate::GovernedRecallPublicReportV1 {
        &self.governed_public_report
    }

    pub fn governed_operator_report(&self) -> &crate::GovernedRecallOperatorReportV1 {
        &self.governed_operator_report
    }

    pub fn lifecycle_report(&self) -> &RuntimeLifecycleReport {
        &self.lifecycle_report
    }
}

pub struct MemoryProjectionOutput {
    pub(crate) provider_payload: ProviderProjectionPayload,
    pub(crate) report: MemoryProjectionReport,
}

impl MemoryProjectionOutput {
    pub fn provider_payload(&self) -> &ProviderProjectionPayload {
        &self.provider_payload
    }

    pub fn report(&self) -> &MemoryProjectionReport {
        &self.report
    }

    pub fn into_parts(self) -> (ProviderProjectionPayload, MemoryProjectionReport) {
        (self.provider_payload, self.report)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryProjectionSourceAudit {
    pub plane: String,
    pub backend: String,
    pub candidate_count: usize,
    pub selected_count: usize,
    pub selected_ids: Vec<String>,
    pub miss_reason: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryProjectionSectionAudit {
    pub name: String,
    pub chars: usize,
    pub included: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryProjectionPrivateGateAudit {
    pub privacy_policy_allowed: bool,
    pub lifecycle_private_depth_allowed: bool,
    pub runtime_private_context_allowed: bool,
    pub foreground_disclosure_allowed: bool,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryProjectionAuditReport {
    pub projection_id: String,
    pub operation: String,
    pub profile: ProfileId,
    pub identity: crate::MemoryIdentity,
    pub scope: crate::MemoryScope,
    pub memory_space_id: String,
    pub subject_id: String,
    pub scoped_runtime: SubjectScopedRuntime,
    pub conversation_id: Option<String>,
    pub source_budget_chars: usize,
    pub render_budget_chars: usize,
    pub system_memory_chars: usize,
    pub injected: bool,
    pub truncated: bool,
    pub private_gate: MemoryProjectionPrivateGateAudit,
    pub source_authority: Vec<PromptProjectionSource>,
    pub agent_skills: AgentSkillProjectionAudit,
    pub agent_tools: AgentToolProjectionAudit,
    pub sources: Vec<MemoryProjectionSourceAudit>,
    pub sections: Vec<MemoryProjectionSectionAudit>,
}
